//! Shared helpers: seeded random formulas, truth tables and a BDD evaluator that only uses the
//! node walk of the contract.
use craft_bdd::{Bdd, Manager, Params};

/// Same generator as the CUDD reference harness (so the care sets of the parity rows match).
pub(crate) struct Rng(pub u64);
impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub(crate) fn bit(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

pub(crate) fn manager(n: u32) -> Manager {
    Manager::new(Params {
        num_vars: n,
        ..Params::default()
    })
}

/// Truth table: index is the assignment, bit `i` of the index is variable `i`.
pub(crate) type Tt = Vec<bool>;

pub(crate) fn tt_from_fn(n: u32, f: impl Fn(u32) -> bool) -> Tt {
    (0..1u32 << n).map(f).collect()
}

/// Evaluate with the node walk only (`node_index`, `then_child`, `else_child`, complement bit).
pub(crate) fn eval(m: &Manager, f: Bdd, a: u64) -> bool {
    let mut f = f;
    let mut neg = false;
    loop {
        if f.is_complement() {
            neg = !neg;
            f = f.regular();
        }
        if m.is_constant(f) {
            return !neg;
        }
        let i = m.node_index(f);
        f = if (a >> i) & 1 == 1 {
            m.then_child(f)
        } else {
            m.else_child(f)
        };
    }
}

pub(crate) fn tt(m: &Manager, f: Bdd, n: u32) -> Tt {
    tt_from_fn(n, |a| eval(m, f, u64::from(a)))
}

#[track_caller]
pub(crate) fn assert_tt(m: &Manager, f: Bdd, n: u32, want: &Tt, what: &str) {
    let got = tt(m, f, n);
    if &got != want {
        let a = got.iter().zip(want).position(|(g, w)| g != w).unwrap();
        panic!(
            "{what}: first difference at assignment {a:#b}: got {}, want {}",
            got[a], want[a]
        );
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Expr {
    Const(bool),
    Var(u32),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Xor(Box<Expr>, Box<Expr>),
    Ite(Box<Expr>, Box<Expr>, Box<Expr>),
}

pub(crate) fn random_expr(r: &mut Rng, n: u32, depth: u32) -> Expr {
    if depth == 0 || r.below(8) == 0 {
        return if r.below(10) == 0 {
            Expr::Const(r.bit())
        } else {
            Expr::Var(r.below(u64::from(n)) as u32)
        };
    }
    let sub = |r: &mut Rng| Box::new(random_expr(r, n, depth - 1));
    match r.below(5) {
        0 => Expr::Not(sub(r)),
        1 => Expr::And(sub(r), sub(r)),
        2 => Expr::Or(sub(r), sub(r)),
        3 => Expr::Xor(sub(r), sub(r)),
        _ => Expr::Ite(sub(r), sub(r), sub(r)),
    }
}

impl Expr {
    pub(crate) fn eval(&self, a: u32) -> bool {
        match self {
            Expr::Const(c) => *c,
            Expr::Var(i) => (a >> i) & 1 == 1,
            Expr::Not(x) => !x.eval(a),
            Expr::And(x, y) => x.eval(a) && y.eval(a),
            Expr::Or(x, y) => x.eval(a) || y.eval(a),
            Expr::Xor(x, y) => x.eval(a) ^ y.eval(a),
            Expr::Ite(x, y, z) => {
                if x.eval(a) {
                    y.eval(a)
                } else {
                    z.eval(a)
                }
            }
        }
    }

    pub(crate) fn tt(&self, n: u32) -> Tt {
        tt_from_fn(n, |a| self.eval(a))
    }

    /// Builds with the contract operations; the result is referenced once, all temporaries are
    /// dereferenced.
    pub(crate) fn build(&self, m: &mut Manager) -> Bdd {
        let r = match self {
            Expr::Const(true) => m.one(),
            Expr::Const(false) => m.zero(),
            Expr::Var(i) => m.ith_var(*i).unwrap(),
            Expr::Not(x) => {
                let a = x.build(m);
                // the complement shares the node: one reference for both handles
                return Manager::not(a);
            }
            Expr::And(x, y) => return bin(m, x, y, Manager::and),
            Expr::Or(x, y) => return bin(m, x, y, Manager::or),
            Expr::Xor(x, y) => return bin(m, x, y, Manager::xor),
            Expr::Ite(x, y, z) => {
                let (a, b, c) = (x.build(m), y.build(m), z.build(m));
                let r = m.ite(a, b, c).unwrap();
                m.reference(r);
                m.deref(a);
                m.deref(b);
                m.deref(c);
                return r;
            }
        };
        m.reference(r);
        r
    }
}

fn bin(
    m: &mut Manager,
    x: &Expr,
    y: &Expr,
    op: fn(&mut Manager, Bdd, Bdd) -> Result<Bdd, craft_bdd::Error>,
) -> Bdd {
    let (a, b) = (x.build(m), y.build(m));
    let r = op(m, a, b).unwrap();
    // Reference the result before the operands are dereferenced: `r` can be `a` or `b`, and
    // Cudd_RecursiveDeref of the last reference kills the node and drops the references to its
    // children at once (cuddRef.c, Cudd_RecursiveDeref); a later Cudd_Ref does not give them
    // back (only cuddReclaim through the unique table does), so the counts would underflow.
    m.reference(r);
    m.deref(a);
    m.deref(b);
    r
}

/// Referenced BDD of a truth table, by Shannon expansion with `ite` over the variable nodes.
pub(crate) fn from_tt(m: &mut Manager, t: &Tt, n: u32) -> Bdd {
    fn rec(m: &mut Manager, t: &Tt, n: u32, i: u32, a: u32) -> Bdd {
        if i == n {
            let c = if t[a as usize] { m.one() } else { m.zero() };
            m.reference(c);
            return c;
        }
        let hi = rec(m, t, n, i + 1, a | (1 << i));
        let lo = rec(m, t, n, i + 1, a);
        let v = m.ith_var(i).unwrap();
        let r = m.ite(v, hi, lo).unwrap();
        m.reference(r);
        m.deref(hi);
        m.deref(lo);
        r
    }
    rec(m, t, n, 0, 0)
}

/// Random subset of the variables as a vector of variable indices, ascending.
pub(crate) fn random_vars(r: &mut Rng, n: u32) -> Vec<u32> {
    (0..n).filter(|_| r.bit()).collect()
}

/// Referenced cube of positive variables.
pub(crate) fn cube_of(m: &mut Manager, vars: &[u32]) -> Bdd {
    let vs: Vec<Bdd> = vars.iter().map(|&v| m.ith_var(v).unwrap()).collect();
    let c = m.compute_cube(&vs, None).unwrap();
    m.reference(c);
    c
}

pub(crate) fn count_true(t: &Tt) -> u64 {
    t.iter().filter(|&&b| b).count() as u64
}
