//! A circuit builder on solver literals: gates that fold constants and repeated inputs, and
//! share equal AND and XOR gates, so a caller keeps only its own map from nodes to literals.
//!
//! The constant is a literal `tru` over variable 0 with a unit clause, so a fold is a
//! comparison of literals and costs no clause. The rules, in the order they are tried:
//!
//! - `and(a, b)`: `F` when either is `F` or they are complements; `b` when `a` is `T` or equal
//!   to `b`; `a` when `b` is `T`; else the gate of the sorted pair, shared when `hash` is on.
//! - `xor(a, b)`: the other input or its complement for a constant input; `F` for equal inputs,
//!   `T` for complements; else the gate of the sorted positive variables, shared, with the
//!   polarity on the returned literal. The key has no polarity, so `xor(!a, b) == !xor(a, b)`.
//! - `mux(c, a, b)`: `a` for `c = T` or `a == b`; `b` for `c = F`; `xor(c, b)` for complement
//!   arms; `and`/`or` when an arm is constant; else a fresh variable and 4 clauses, not shared.
//! - `and_many`/`or_many`: constants dropped, repeats removed, a complement pair or `F` gives
//!   `F`; none is `T`, one is itself; else one gate of `n + 1` clauses.
//! - `maj(a, b, c)`: a repeated input is the answer, a complement pair leaves the third, a
//!   constant leaves `and`/`or` of the other two; else a fresh variable and 6 clauses.
//!
//! Variables are allocated in the order of the calls: the constant first, then one per new gate.
//! A caller that must reproduce a clause stream relies on that order.
//!
//! The builder is for passes whose answer is a self-check or a cost. The equivalence checkers
//! keep their own encoders: a bug here must not be able to hide a bug there (trust boundary,
//! `design/platform/sat-solving.md`).

use crate::batsat_backend::BatSolver;
use crate::gates;
use crate::solver::SatSolver;
use crate::types::Lit;
use sc_core::sorted::SortedMap;

/// A table over more inputs than [`Circuit::table`] takes (6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wide {
    /// The number of inputs that were given.
    pub inputs: usize,
}

/// A literal of an AIG that names a node that is not built yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadNode {
    /// The literal as it was given: node number times two, plus one when complemented.
    pub lit: u32,
}

/// The circuit builder over solver `S`.
pub struct Circuit<S: SatSolver = BatSolver> {
    s: S,
    tru: Lit,
    /// Share equal AND and XOR gates. Off only to keep the operand order of a caller that
    /// measures its own clauses. The folds stay on.
    pub hash: bool,
    and_map: SortedMap<(Lit, Lit), Lit>,
    xor_map: SortedMap<(Lit, Lit), Lit>,
}

impl<S: SatSolver> Circuit<S> {
    /// A circuit over a fresh `solver`: variable 0 is the constant, with its unit clause.
    pub fn new(mut solver: S) -> Self {
        let tru = Lit::pos(solver.new_var());
        solver.add_clause(&[tru]);
        Self {
            s: solver,
            tru,
            hash: true,
            and_map: SortedMap::new(),
            xor_map: SortedMap::new(),
        }
    }

    /// The solver, to add other clauses and to solve.
    pub fn solver_mut(&mut self) -> &mut S {
        &mut self.s
    }

    /// The solver, when the circuit is done.
    pub fn into_solver(self) -> S {
        self.s
    }

    /// A fresh positive literal.
    pub fn fresh(&mut self) -> Lit {
        Lit::pos(self.s.new_var())
    }

    /// The constant true.
    #[must_use]
    pub fn tru(&self) -> Lit {
        self.tru
    }

    /// The constant false.
    #[must_use]
    pub fn fals(&self) -> Lit {
        !self.tru
    }

    /// The constant `b`.
    #[must_use]
    pub fn konst(&self, b: bool) -> Lit {
        if b { self.tru } else { !self.tru }
    }

    /// `a & b`.
    #[inline]
    pub fn and(&mut self, a: Lit, b: Lit) -> Lit {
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
        if self.hash
            && let Some(&v) = self.and_map.get(&key)
        {
            return v;
        }
        let v = self.fresh();
        gates::add_and(&mut self.s, v, key.0, key.1);
        if self.hash {
            self.and_map.insert(key, v);
        }
        v
    }

    /// `a | b`.
    #[inline]
    pub fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.and(!a, !b)
    }

    /// `a ^ b`.
    #[inline]
    pub fn xor(&mut self, a: Lit, b: Lit) -> Lit {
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
        let hit = if self.hash {
            self.xor_map.get(&key).copied()
        } else {
            None
        };
        let v = if let Some(v) = hit {
            v
        } else {
            let v = self.fresh();
            gates::add_xor(&mut self.s, v, key.0, key.1);
            if self.hash {
                self.xor_map.insert(key, v);
            }
            v
        };
        if inv { !v } else { v }
    }

    /// `a == b`.
    #[inline]
    pub fn eq(&mut self, a: Lit, b: Lit) -> Lit {
        !self.xor(a, b)
    }

    /// `c ? a : b`.
    #[inline]
    pub fn mux(&mut self, c: Lit, a: Lit, b: Lit) -> Lit {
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

    /// `c ? a : b`, under the name of the gate in a netlist.
    #[inline]
    pub fn ite(&mut self, c: Lit, a: Lit, b: Lit) -> Lit {
        self.mux(c, a, b)
    }

    /// The AND of all `xs`: `T` for none.
    pub fn and_many(&mut self, xs: &[Lit]) -> Lit {
        let mut v: Vec<Lit> = xs.iter().copied().filter(|&x| x != self.tru).collect();
        v.sort_unstable();
        v.dedup();
        // Sorted by variable, positive first: a complement pair is adjacent.
        if v.contains(&!self.tru) || v.windows(2).any(|w| w[0] == !w[1]) {
            return !self.tru;
        }
        match v.as_slice() {
            [] => self.tru,
            [x] => *x,
            _ => {
                let o = self.fresh();
                let mut all = vec![o];
                for &x in &v {
                    self.s.add_clause(&[!o, x]);
                    all.push(!x);
                }
                self.s.add_clause(&all);
                o
            }
        }
    }

    /// The OR of all `xs`: `F` for none.
    pub fn or_many(&mut self, xs: &[Lit]) -> Lit {
        let n: Vec<Lit> = xs.iter().map(|&x| !x).collect();
        !self.and_many(&n)
    }

    /// The majority of three.
    pub fn maj(&mut self, a: Lit, b: Lit, c: Lit) -> Lit {
        for (x, y, z) in [(a, b, c), (a, c, b), (b, c, a)] {
            if x == y {
                return x;
            }
            if x == !y {
                return z;
            }
        }
        for (k, x, y) in [(a, b, c), (b, a, c), (c, a, b)] {
            if k == self.tru {
                return self.or(x, y);
            }
            if k == !self.tru {
                return self.and(x, y);
            }
        }
        let n = self.fresh();
        self.s.add_clause(&[!a, !b, n]);
        self.s.add_clause(&[!a, !c, n]);
        self.s.add_clause(&[!b, !c, n]);
        self.s.add_clause(&[a, b, !n]);
        self.s.add_clause(&[a, c, !n]);
        self.s.add_clause(&[b, c, !n]);
        n
    }

    /// The sum and the carry of `a + b + c`.
    pub fn full_add(&mut self, a: Lit, b: Lit, c: Lit) -> (Lit, Lit) {
        let p = self.xor(a, b);
        let sum = self.xor(p, c);
        (sum, self.maj(a, b, c))
    }

    /// The bits of `xs + ys + cin` modulo `2^n`, with `n` the shorter length. The carry out of
    /// the last bit is not built.
    pub fn add(&mut self, xs: &[Lit], ys: &[Lit], cin: Lit) -> Vec<Lit> {
        let len = xs.len().min(ys.len());
        let mut carry = cin;
        let mut out = Vec::with_capacity(len);
        for (i, (&p, &q)) in xs.iter().zip(ys).enumerate() {
            if i + 1 < len {
                let (sum, cout) = self.full_add(p, q, carry);
                out.push(sum);
                carry = cout;
            } else {
                let h = self.xor(p, q);
                out.push(self.xor(h, carry));
            }
        }
        out
    }

    /// A fresh `d` with `d -> a != b`: 2 clauses, no fold. `d` false says nothing.
    pub fn differ(&mut self, a: Lit, b: Lit) -> Lit {
        let d = self.fresh();
        self.s.add_clause(&[!d, a, b]);
        self.s.add_clause(&[!d, !a, !b]);
        d
    }

    /// Asserts that `xs` and `ys` differ in at least one position (the shorter length): one
    /// [`Circuit::differ`] per position and one clause over them. Empty is unsatisfiable.
    pub fn any_differs(&mut self, xs: &[Lit], ys: &[Lit]) {
        let ds: Vec<Lit> = xs
            .iter()
            .zip(ys)
            .map(|(&x, &y)| self.differ(x, y))
            .collect();
        self.s.add_clause(&ds);
    }

    /// The function of up to 6 inputs with the truth table `bits` (bit `i` is the value at the
    /// input assignment whose bit `j` is input `j`). The constant and repeated inputs are
    /// folded first, so a table that the constants resolve to a constant or a projection costs
    /// no clause; else one fresh variable and one clause per row.
    ///
    /// # Errors
    ///
    /// [`Wide`] for more than 6 inputs.
    pub fn table(&mut self, ins: &[Lit], bits: u64) -> Result<Lit, Wide> {
        if ins.len() > 6 {
            return Err(Wide { inputs: ins.len() });
        }
        let mut vars: Vec<Lit> = Vec::new();
        let mut at: Vec<Result<bool, usize>> = Vec::new();
        for &l in ins {
            if l == self.tru {
                at.push(Ok(true));
            } else if l == !self.tru {
                at.push(Ok(false));
            } else {
                let j = vars.iter().position(|&v| v == l).unwrap_or_else(|| {
                    vars.push(l);
                    vars.len() - 1
                });
                at.push(Err(j));
            }
        }
        let rows = 1usize << vars.len();
        let table: Vec<bool> = (0..rows)
            .map(|a| {
                let mut row = 0usize;
                for (i, x) in at.iter().enumerate() {
                    let v = match x {
                        Ok(b) => *b,
                        Err(j) => a >> j & 1 == 1,
                    };
                    row |= usize::from(v) << i;
                }
                bits >> row & 1 == 1
            })
            .collect();
        if table.iter().all(|&b| b) {
            return Ok(self.tru);
        }
        if table.iter().all(|&b| !b) {
            return Ok(!self.tru);
        }
        for (j, &v) in vars.iter().enumerate() {
            if (0..rows).all(|a| table[a] == (a >> j & 1 == 1)) {
                return Ok(v);
            }
            if (0..rows).all(|a| table[a] != (a >> j & 1 == 1)) {
                return Ok(!v);
            }
        }
        let o = self.fresh();
        for (a, &t) in table.iter().enumerate() {
            let mut clause: Vec<Lit> = vars
                .iter()
                .enumerate()
                .map(|(j, &v)| if a >> j & 1 == 1 { !v } else { v })
                .collect();
            clause.push(if t { o } else { !o });
            self.s.add_clause(&clause);
        }
        Ok(o)
    }

    /// The output of an AIG over the literals `vars`: node 0 is false, nodes `1..=vars.len()`
    /// are `vars`, then one node per entry of `ands`. A literal is `2 * node` plus one when
    /// complemented.
    ///
    /// # Errors
    ///
    /// [`BadNode`] for a literal that names a node that is not built yet.
    pub fn aig(&mut self, vars: &[Lit], ands: &[[u32; 2]], output: u32) -> Result<Lit, BadNode> {
        let mut node: Vec<Lit> = Vec::with_capacity(1 + vars.len() + ands.len());
        node.push(!self.tru);
        node.extend_from_slice(vars);
        let at = |node: &[Lit], l: u32| -> Result<Lit, BadNode> {
            let n = node
                .get((l >> 1) as usize)
                .copied()
                .ok_or(BadNode { lit: l })?;
            Ok(if l & 1 == 1 { !n } else { n })
        };
        for &[x, y] in ands {
            let (lx, ly) = (at(&node, x)?, at(&node, y)?);
            let o = self.and(lx, ly);
            node.push(o);
        }
        at(&node, output)
    }
}
