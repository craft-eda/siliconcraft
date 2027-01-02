//! The terms of a simplified formula as one store of `craft-blast`.
//!
//! The walk goes over the cone of the assertions, operands first (the id order of an `Arena` is
//! topological) and without recursion. Each term becomes one call of an operator of
//! [`craft_blast::proved::Gates`]. The clauses of the store and the units of the roots (returned by
//! [`Store::roots`]) are all that the solver and the proof checker get in the proved mode, see
//! [`crate::cadical::Certified::solve_store`].
//!
//! # What is trusted
//!
//! The circuits and the clauses are proved: for each value of the inputs the clauses have a
//! solution in which each operator has its value (`blast_sound` of `craft-blast`). This module is
//! not proved. It is trusted to do three things, and it does nothing else (no rewriting, no
//! sharing, no choice between forms):
//!
//! 1. Each term calls the operator of `craft-blast` that has the meaning of [`crate::eval::apply`],
//!    with the operands in the order of the term. The operators that `craft-blast` has not are
//!    written here in the plainest form of `apply`: `sdiv`, `srem` and `smod` from the absolute
//!    values, `udivrem` and the sign bits (a divisor of 0 goes through the words `q0` = all ones
//!    and `r0` = the dividend of `udivrem`, which is what `udiv` and `urem` give).
//! 2. Each assertion is a root, and each root becomes a unit clause. A dropped root can only make
//!    a formula look satisfiable (a `sat` is checked on the formula as read, so it is found out).
//!    A root that is not the assertion can give a wrong `unsat`, which nothing after this walk
//!    finds out.
//! 3. A variable of the formula is the inputs of its bits, lowest bit first, and a constant is
//!    the literals `TRUE` and `FALSE`. A model is read back through the same inputs.
//!
//! The rewriting before the walk is not proved: the proof is of the
//! simplified formula, and the answer `unsat` says so (`Proof::Formula`).

use std::time::Duration;

use craft_blast::proved::{BlastError, FALSE, Gates, Sink, TRUE, concat, extract, sign_extend};
use craft_sat::SatSolver;

use crate::cadical::{ToSolver, thread_cpu};
use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// The bits of one variable of the formula.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    /// The number of the variable in the arena.
    pub var: u32,
    /// The literals of its bits, the lowest first. Each is a positive literal of an input.
    pub bits: Vec<i32>,
}

/// A planted mistake, for the tests: each one must be found by them.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The two operands of a binary operator in the other order.
    SwappedOperands,
    /// The quotient by 0 is 0 and not all ones.
    ZeroQuotient,
    /// The remainder by 0 is the divisor and not the dividend.
    ZeroRest,
    /// The signed division is the unsigned one.
    SignedAsUnsigned,
    /// `smod` has no case for a remainder of 0.
    SmodWithoutZero,
    /// The last root is left out.
    DroppedRoot,
}

/// The store of a formula, with its roots.
pub struct Store {
    /// The gates.
    pub gates: Gates,
    /// The literal of each assertion. The clauses of the store and one unit clause for each of
    /// these say the formula.
    pub roots: Vec<i32>,
    /// The word of each term that was asked for, the lowest bit first.
    pub words: Vec<Vec<i32>>,
    /// The variables of the formula that the assertions reach.
    pub inputs: Vec<Input>,
    /// The CPU time of the walk.
    pub build: Duration,
}

/// `n` bits that are 1.
fn ones(n: usize) -> Vec<i32> {
    vec![TRUE; n]
}

/// `n` bits that are 0.
fn zeros(n: usize) -> Vec<i32> {
    vec![FALSE; n]
}

/// The absolute value of the word `x` read as a number with a sign.
fn abs(g: &mut Gates, x: &[i32]) -> Result<Vec<i32>, BlastError> {
    let negated = g.neg(x)?;
    g.ite_word(x[x.len() - 1], &negated, x)
}

/// The quotient and the remainder of `x` by `y`: for a divisor of 0 all ones and `x`.
fn divide(
    g: &mut Gates,
    x: &[i32],
    y: &[i32],
    fault: Option<Fault>,
) -> Result<(Vec<i32>, Vec<i32>), BlastError> {
    let q0 = if fault == Some(Fault::ZeroQuotient) {
        zeros(x.len())
    } else {
        ones(x.len())
    };
    let r0 = if fault == Some(Fault::ZeroRest) { y } else { x };
    g.udivrem(x, y, &q0, r0)
}

/// `sdiv`, `srem` and `smod`, written as `eval::apply` defines them.
fn signed(
    g: &mut Gates,
    op: Op,
    x: &[i32],
    y: &[i32],
    fault: Option<Fault>,
) -> Result<Vec<i32>, BlastError> {
    let n = x.len();
    if n == 0 || y.len() != n {
        return Err(BlastError::Width);
    }
    let (sx, sy) = (x[n - 1], y[n - 1]);
    let (ax, ay) = (abs(g, x)?, abs(g, y)?);
    let (q, r) = divide(g, &ax, &ay, fault)?;
    match op {
        Op::Sdiv => {
            let differ = g.xor(sx, sy)?;
            let negated = g.neg(&q)?;
            g.ite_word(differ, &negated, &q)
        }
        Op::Srem => {
            let negated = g.neg(&r)?;
            g.ite_word(sx, &negated, &r)
        }
        _ => {
            let negated = g.neg(&r)?;
            let base = g.ite_word(sx, &negated, &r)?;
            let differ = g.xor(sx, sy)?;
            let addend = g.ite_word(differ, y, &zeros(n))?;
            let sum = g.add(&base, &addend)?;
            let none = g.eq(&r, &zeros(n))?;
            let none = if fault == Some(Fault::SmodWithoutZero) {
                FALSE
            } else {
                none
            };
            g.ite_word(none, &r, &sum)
        }
    }
}

/// The word of one operator on the words of its operands.
fn operator(
    g: &mut Gates,
    op: Op,
    width: u32,
    low: u32,
    x: &[&[i32]],
    fault: Option<Fault>,
) -> Result<Vec<i32>, BlastError> {
    let swapped = [x.get(1).copied().unwrap_or(&[]), x[0]];
    let x = if fault == Some(Fault::SwappedOperands) && x.len() == 2 {
        &swapped[..]
    } else {
        x
    };
    let op = match (op, fault) {
        (Op::Sdiv, Some(Fault::SignedAsUnsigned)) => Op::Udiv,
        _ => op,
    };
    Ok(match op {
        Op::Not => g.not_word(x[0])?,
        Op::Neg => g.neg(x[0])?,
        Op::And => g.and_word(x[0], x[1])?,
        Op::Or => g.or_word(x[0], x[1])?,
        Op::Xor => g.xor_word(x[0], x[1])?,
        Op::Add => g.add(x[0], x[1])?,
        Op::Sub => g.sub(x[0], x[1])?,
        Op::Mul => g.mul(x[0], x[1])?,
        Op::Udiv => divide(g, x[0], x[1], fault)?.0,
        Op::Urem => divide(g, x[0], x[1], fault)?.1,
        Op::Sdiv | Op::Srem | Op::Smod => signed(g, op, x[0], x[1], fault)?,
        Op::Shl => g.shl(x[0], x[1])?,
        Op::Lshr => g.lshr(x[0], x[1])?,
        Op::Ashr => g.ashr(x[0], x[1])?,
        Op::Eq => vec![g.eq(x[0], x[1])?],
        Op::Ult => vec![g.ult(x[0], x[1])?],
        Op::Ule => vec![g.ule(x[0], x[1])?],
        Op::Slt => vec![g.slt(x[0], x[1])?],
        Op::Sle => vec![g.sle(x[0], x[1])?],
        Op::Ite => {
            if x[0].len() != 1 {
                return Err(BlastError::Width);
            }
            g.ite_word(x[0][0], x[1], x[2])?
        }
        Op::Concat => concat(x[0], x[1])?,
        Op::Extract => extract(x[0], low as usize, width as usize)?,
        Op::Sext => sign_extend(x[0], width as usize)?,
        Op::Const | Op::Var => return Err(BlastError::Literal),
    })
}

/// The store of the formula `assertions`, all to be true together.
///
/// # Errors
///
/// The [`BlastError`] of `craft-blast` for a call that it refuses: too many variables, or a word
/// of the wrong width (an assertion of more than one bit, or a term whose width is not the width
/// of its word).
pub fn blast(a: &Arena, assertions: &[TermId]) -> Result<Store, BlastError> {
    blast_with(a, assertions, None)
}

/// [`blast`] with a planted `fault` for the tests.
///
/// # Errors
///
/// As [`blast`].
#[doc(hidden)]
pub fn blast_with(
    a: &Arena,
    assertions: &[TermId],
    fault: Option<Fault>,
) -> Result<Store, BlastError> {
    let mut store = blast_words(a, assertions, fault)?;
    let mut roots = Vec::with_capacity(assertions.len());
    for word in &store.words {
        match word[..] {
            [bit] => roots.push(bit),
            _ => return Err(BlastError::Width),
        }
    }
    if fault == Some(Fault::DroppedRoot) {
        roots.pop();
    }
    store.roots = roots;
    Ok(store)
}

/// The store of the terms `terms`, of any widths, and their words. It has no roots. With a
/// planted `fault` for the tests.
///
/// # Errors
///
/// As [`blast`], without the width of the assertions.
#[doc(hidden)]
pub fn blast_words(a: &Arena, terms: &[TermId], fault: Option<Fault>) -> Result<Store, BlastError> {
    let start = thread_cpu();
    let mut g = Gates::new();
    let mut words: Vec<Vec<i32>> = vec![Vec::new(); a.len()];
    let mut inputs = Vec::new();
    for t in a.cone(terms) {
        let n = a.node(t);
        let word = match n.op {
            Op::Const => {
                let v = a.value(t).ok_or(BlastError::Literal)?;
                (0..n.width)
                    .map(|i| if v.bit(i) { TRUE } else { FALSE })
                    .collect()
            }
            Op::Var => {
                let bits = (0..n.width)
                    .map(|_| g.input())
                    .collect::<Result<Vec<i32>, _>>()?;
                inputs.push(Input {
                    var: n.args[0],
                    bits: bits.clone(),
                });
                bits
            }
            op => {
                let x: Vec<&[i32]> = n
                    .children()
                    .map(|c| words[c.0 as usize].as_slice())
                    .collect();
                operator(&mut g, op, n.width, n.args[1], &x, fault)?
            }
        };
        if word.len() != n.width as usize {
            return Err(BlastError::Width);
        }
        words[t.0 as usize] = word;
    }
    Ok(Store {
        gates: g,
        roots: Vec::new(),
        words: terms.iter().map(|&t| words[t.0 as usize].clone()).collect(),
        inputs,
        build: Duration::from_secs_f64((thread_cpu() - start).max(0.0)),
    })
}

/// The values of the variables that the store has inputs for, when `value(v)` is the value of
/// the variable number `v` of the store (from 1).
#[must_use]
pub fn model(inputs: &[Input], value: impl Fn(u32) -> bool) -> Vec<(u32, Bv)> {
    inputs
        .iter()
        .map(|input| {
            let mut v = Bv::zero(input.bits.len() as u32);
            for (i, &bit) in input.bits.iter().enumerate() {
                if value(bit.unsigned_abs()) == (bit > 0) {
                    v.set(i as u32);
                }
            }
            (input.var, v)
        })
        .collect()
}

impl Store {
    /// The variables of the store, `1..=n`, in the order in which their clauses are written.
    #[must_use]
    pub fn vars(&self) -> Vec<u32> {
        (1..=self.gates.vars()).collect()
    }

    /// Gives the clauses of the store and then the unit of each root to `sat`. The number of
    /// clauses.
    ///
    /// # Errors
    ///
    /// The [`BlastError`] of `write`.
    pub fn add_to(&self, sat: &mut dyn SatSolver) -> Result<u64, BlastError> {
        while sat.num_vars() < self.gates.vars() {
            sat.new_var();
        }
        let mut sink = ToSolver(sat, 0);
        self.gates.write(&self.vars(), &mut sink)?;
        for &r in &self.roots {
            sink.clause(&[r]);
        }
        Ok(sink.1)
    }
}
