//! Adds the low sum bits that the second side of a question does not have.
//!
//! Two sums of a design can have the same low bits: `x y - r` in 46 bits, and in 24 bits with other
//! high bits of `r`. Synthesis then keeps the low bits of one of them. The other one still has its
//! counters and the carry into the first bit that is read, but no gate for the bits below. So its word
//! starts at that carry, which is a function of the whole product below it, and no search proves it.
//!
//! [`add_low_sums`] writes the missing bits as gates at the end of the second side: it finds the rows
//! that the counters leave in each low column and adds them with a ripple adder. The word is whole
//! then, and the carry out of the new adder is the gate that is there. A new gate is a definition, so
//! nothing here has to be trusted: with a wrong row the new goals fail, and those of the caller are
//! about the same literals as before.

use std::collections::{BTreeMap, BTreeSet};

use craft_kernel::Job;
use craft_sat::BatSolver;

use crate::ProveError;
use crate::adders::{Adders, BATCH, Digest, Logic, WORDS, fold, inputs, mixed};
use crate::algebra::Atom;
use crate::cone::{Cone, ConeError, Lit};
use crate::linear::{Coef, Form};
use crate::sim::Sim;
use crate::sweep::marks;
use crate::task::Goal;
use crate::word::{Block, Output, Reading};

/// The nodes that count as one unit of work of the job, as a conflict does.
const UNIT: usize = 1_000;

/// The rows that a final adder adds.
const ROWS: usize = 2;

/// A literal by its values: the class of its node, and the complement.
type Value = (u32, bool);

/// The literals of one column of a sum, each with how often it is there.
type Column = BTreeMap<Value, usize>;

/// Adds the low bits that the second side of `cone` does not have to the sums that `goals` read, as gates
/// of the second side. `low` are more literals of the first side whose logic is searched: the low bits of
/// the words of the goals. Gives the goals that say what the new gates are. Nothing else changes; a goal of
/// the caller can be proved together with them that is not proved alone.
///
/// Serial but for the search for adders and the simulation: the words of a few open goals.
///
/// # Errors
/// [`ProveError`] when the cone is too large or the job is cancelled.
pub fn add_low_sums(
    cone: &mut Cone,
    goals: &[Goal],
    low: &[Lit],
    seed: u64,
    job: &Job,
) -> Result<Vec<Goal>, ProveError> {
    let roots = || {
        goals
            .iter()
            .map(|g| g.lits())
            .chain(low.iter().map(|l| [*l; 2]))
    };
    let mark = marks(cone, roots());
    let logic = Logic::new(cone, &mark, |l| l, roots().flatten().map(Lit::node));
    let adders = Adders::new(&logic, (seed, &[]), &|_| 0)?;
    let words = adders.without_low_bits();
    if words.is_empty() {
        return Ok(Vec::new());
    }
    // One pass over the logic for the search and one for the values.
    let done = logic.from.len().div_ceil(UNIT);
    job.charge(u64::try_from(done).unwrap_or(u64::MAX))?;
    let read = Reading::same(&logic);
    let counters = Counters::new(&adders);
    let whole = |l: &Lit| Lit::new(logic.from[l.node() as usize], l.is_compl());
    let mut guesses: Vec<Vec<Guess>> = Vec::new();
    for (chain, n) in &words {
        let mut all = Vec::new();
        // A difference is the complement of a sum. The gates of the second side say which one it adds.
        for flip in [false, true] {
            // With the bit above, whose carries tell a row that is subtracted in the last column.
            let bits = adders.signed(&chain[..=*n]).into_iter();
            let bits: Vec<Lit> = bits.map(|l| l.flip(flip)).collect();
            let mut solver = BatSolver::new();
            let form = Block::new(&adders, &read, &mut solver, job).leaves(&bits);
            let Some(columns) = columns(&adders, &read, &form, *n) else {
                continue;
            };
            // The 1 of a difference is the carry into the last adder, or it is in a counter.
            for into in [true, false] {
                let rows = counters.reduce(columns.clone(), into);
                let rows = rows.and_then(|r| r.iter().map(|c| adders.literals(c)).collect());
                let bits = bits[..*n].iter().map(whole).collect();
                all.extend(rows.map(|rows| Guess::new(rows, bits)));
            }
        }
        guesses.push(all);
    }
    let gates = values(cone, &mark, seed, &mut guesses)?;
    let mut out = Vec::new();
    for all in guesses {
        let mut found = all.into_iter().filter(|g| g.is_right);
        let found = found.find_map(|g| Some((gates.get(&g.carry.0).copied()?, g)));
        if let Some(((gate, flip), g)) = found {
            let gate = Lit::new(gate, flip != g.carry.1);
            g.write(gate, cone, &mut out)
                .map_err(|_| ProveError::TooLarge)?;
        }
    }
    Ok(out)
}

/// An adder that can give the low bits of a word.
struct Guess {
    /// Per column at most [`ROWS`] literals, and in one of them the carry into it.
    rows: Vec<Vec<Lit>>,
    /// The bits of the first side.
    bits: Vec<Lit>,
    /// Whether the sums had the values of the bits so far.
    is_right: bool,
    /// The values of the carry out.
    carry: Digest,
}

impl Guess {
    fn new(rows: Vec<Vec<Lit>>, bits: Vec<Lit>) -> Guess {
        Guess {
            rows,
            bits,
            is_right: true,
            carry: (0, false),
        }
    }

    /// Runs the adder on one word of values.
    fn run(&mut self, first: bool, value: impl Fn(Lit) -> u64) {
        let mut carry = 0;
        for (of, bit) in self.rows.iter().zip(&self.bits) {
            let at = |k: usize| of.get(k).map(|l| value(*l));
            let (x, y) = (at(0).unwrap_or(0), at(1).unwrap_or(0));
            let c = at(ROWS).unwrap_or(carry);
            self.is_right &= x ^ y ^ c == value(*bit);
            carry = (x & y) | (x & c) | (y & c);
        }
        self.carry = fold(self.carry, first, std::iter::once(carry));
    }

    /// Adds the gates to `cone`, and to `out` what they are; `gate` is the carry out.
    fn write(self, gate: Lit, cone: &mut Cone, out: &mut Vec<Goal>) -> Result<(), ConeError> {
        let mut carry = Lit::FALSE;
        for (of, bit) in self.rows.iter().zip(self.bits) {
            let at = |k: usize| of.get(k).copied();
            let (x, y) = (at(0).unwrap_or(Lit::FALSE), at(1).unwrap_or(Lit::FALSE));
            carry = at(ROWS).unwrap_or(carry);
            let half = cone.xor(x, y)?;
            out.push(Goal::Equal(bit, cone.xor(half, carry)?));
            let (both, one) = (cone.and(x, y)?, cone.and(half, carry)?);
            carry = !cone.and(!both, !one)?;
        }
        out.push(Goal::Equal(gate, carry));
        Ok(())
    }
}

/// Runs the guesses on patterns. Gives the first gate of the second side with each digest, and whether
/// its values were complemented for it. Memory: the values of [`BATCH`] words and a digest for each node.
fn values(
    cone: &Cone,
    mark: &[bool],
    seed: u64,
    guesses: &mut [Vec<Guess>],
) -> Result<BTreeMap<u64, (u32, bool)>, ProveError> {
    let sim = Sim::new(cone)?;
    let gates = (cone.split()..cone.end()).filter(|&n| mark[n as usize] && cone.is_gate(n));
    let mut gates: Vec<(u32, Digest)> = gates.map(|n| (n, (0, false))).collect();
    for at in 0..WORDS / BATCH {
        let v = sim.run(&mixed(seed, at, cone.leaves()))?;
        for w in 0..BATCH {
            let first = at == 0 && w == 0;
            for (n, d) in &mut gates {
                *d = fold(*d, first, std::iter::once(v.word(Lit::new(*n, false), w)));
            }
            for g in guesses.iter_mut().flatten() {
                g.run(first, |l| v.word(l, w));
            }
        }
    }
    let mut out = BTreeMap::new();
    for (n, (d, flip)) in gates {
        out.entry(d).or_insert((n, flip));
    }
    Ok(out)
}

/// What the low `n` columns of `form` add up. `None` when that is no sum of literals.
fn columns(
    adders: &Adders<'_>,
    read: &Reading<'_>,
    form: &Form<Atom>,
    n: usize,
) -> Option<Vec<Column>> {
    let mut out = vec![Column::new(); n];
    let mut put = |l: Lit, c: Coef| {
        let words = form.reduce(c).words();
        for (i, col) in out.iter_mut().enumerate() {
            if words[i / 64] >> (i % 64) & 1 == 1 {
                *col.entry(adders.value(l)).or_insert(0) += 1;
            }
        }
    };
    let ones = |c: Coef| {
        let words = form.reduce(c).words();
        words.iter().map(|w| w.count_ones()).sum::<u32>()
    };
    let mut constant = form.constant();
    for (atom, c) in form
        .terms()
        .filter(|(_, c)| (c.trailing_zeros() as usize) < n)
    {
        let gate = match *atom {
            Atom::Node(n) => n,
            Atom::Product(x, y) => read.product(x, y)?,
            Atom::Majority(_) => return None,
        };
        // `-c x` is `c !x - c`.
        let less = c.wrapping_neg();
        let minus = ones(less) < ones(c);
        put(Lit::new(gate, minus), if minus { less } else { c });
        if minus {
            constant = constant.wrapping_add(c);
        }
    }
    put(Lit::TRUE, constant);
    Some(out)
}

/// The inputs of a counter with those that are the constant 1, its sum and its carry.
struct Counter {
    of: Vec<Value>,
    sum: Value,
    carry: Value,
}

/// The counters of the second side.
struct Counters {
    all: Vec<Counter>,
    /// Per literal, the counters that have it as their first input.
    first: BTreeMap<Value, Vec<usize>>,
    /// The pairs of inputs of the counters of three.
    pairs: BTreeSet<[Value; 2]>,
    /// The constant 1.
    one: Value,
}

impl Counters {
    fn new(adders: &Adders<'_>) -> Counters {
        let found = &adders.sides[1];
        let mut out = Counters {
            all: Vec::new(),
            first: BTreeMap::new(),
            pairs: BTreeSet::new(),
            one: adders.value(Lit::TRUE),
        };
        let mut seen: BTreeSet<Vec<Value>> = BTreeSet::new();
        for f in found.facts.iter().filter(|f| f.output == Output::Carry) {
            let Some(&s) = found.sums_of(inputs(f.of)).first() else {
                continue;
            };
            let sum = found.facts[s as usize].out;
            // The sum and the majority of three complements are the complements of theirs.
            for flip in [false, true] {
                let of = f.of.map(|l| l.flip(flip));
                let odd = of.iter().filter(|l| l.is_compl()).count() % 2 == 1;
                let own = of.iter().filter(|l| **l != Lit::FALSE);
                let mut key: Vec<Value> = own.map(|&l| adders.value(l)).collect();
                key.sort_unstable();
                if !seen.insert(key.clone()) {
                    continue;
                }
                if let [x, y, z] = key[..] {
                    out.pairs.extend([[x, y], [x, z], [y, z]]);
                }
                let k = out.all.len();
                out.first.entry(key[0]).or_default().push(k);
                out.all.push(Counter {
                    of: key,
                    sum: adders.value(sum.flip(odd)),
                    carry: adders.value(f.out.flip(flip)),
                });
            }
        }
        out
    }

    /// Takes the counters out of `columns` until each has two rows at most. With `into` a third row in the
    /// first column that is not empty is the carry into it, when it is the constant 1. `None` when they do
    /// not get there.
    fn reduce(&self, mut columns: Vec<Column>, into: bool) -> Option<Vec<Vec<Value>>> {
        let height = |c: &Column| c.values().sum::<usize>();
        let first = columns.iter().position(|c| !c.is_empty()).filter(|_| into);
        let first = first.filter(|&i| height(&columns[i]) == ROWS + 1);
        let into = first.filter(|&i| columns[i].remove(&self.one) == Some(1));
        for i in 0..columns.len() {
            while height(&columns[i]) > ROWS {
                let k = self.next(&columns[i])?;
                let c = &self.all[k];
                for l in &c.of {
                    let n = columns[i].get_mut(l)?;
                    *n -= 1;
                    if *n == 0 {
                        columns[i].remove(l);
                    }
                }
                *columns[i].entry(c.sum).or_insert(0) += 1;
                if let Some(next) = columns.get_mut(i + 1) {
                    *next.entry(c.carry).or_insert(0) += 1;
                }
            }
        }
        let rows = |(i, c): (usize, &Column)| {
            let all = c.iter().flat_map(|(l, n)| std::iter::repeat_n(*l, *n));
            all.chain((into == Some(i)).then_some(self.one)).collect()
        };
        Some(columns.iter().enumerate().map(rows).collect())
    }

    /// The counter to take next out of a column: one of three, else one of two. The sum and the carry of
    /// two inputs of a counter of three are gates in it, and no counter.
    fn next(&self, column: &Column) -> Option<usize> {
        let first = column.keys().filter_map(|l| self.first.get(l));
        let is_there = |k: &usize| self.all[*k].of.iter().all(|l| column.contains_key(l));
        let found: Vec<usize> = first.flatten().copied().filter(is_there).collect();
        let three = found.iter().find(|k| self.all[**k].of.len() == 3);
        let two = || {
            found.iter().find(|k| match self.all[**k].of[..] {
                [x, y] => ![x, y].contains(&self.one) && !self.pairs.contains(&[x, y]),
                _ => false,
            })
        };
        three.or_else(two).copied()
    }
}
