//! The passes over the whole formula: rewriting, equality substitution and the use of an
//! assertion inside the other ones, until nothing changes.
//!
//! The passes are those of the preprocessor of Bitwuzla 0.9.1 (`variable_substitution`,
//! `embedded_constraints`, `flatten_and`; MIT, see `LICENSE-BITWUZLA`).

use crate::eval::apply;
use crate::limits::Caps;
use crate::normalize::Normalizer;
use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// The most rounds. A round that changes nothing ends the loop earlier.
const ROUNDS: u32 = 64;
/// No term, in the walk over the definitions.
const NO_TERM: u32 = u32::MAX;

/// A formula in rewritten form, with what is needed to turn a model of it into one of the
/// formula it came from.
pub struct Simplified {
    /// The terms, with the same variable numbers as the formula it came from.
    pub arena: Arena,
    /// The assertions. Empty when the formula is true, and one constant 0 when it is false.
    pub assertions: Vec<TermId>,
    /// The variables that a term replaced, in the order of replacement.
    replaced: Vec<(u32, TermId)>,
    /// The number of rounds.
    pub rounds: u32,
    norm: Normalizer,
}

impl Simplified {
    /// Fills in the values of the replaced variables, and returns the number of terms it
    /// evaluated.
    pub fn complete(&self, vars: &mut [Bv]) -> usize {
        let mut val: Vec<Option<Bv>> = vec![None; self.arena.len()];
        let mut count = 0;
        // A replacement uses only variables that were replaced later or not at all, so their
        // values are known here, and the value of each term stays.
        for &(v, root) in self.replaced.iter().rev() {
            let mut stack = vec![root];
            while let Some(&t) = stack.last() {
                if val[t.0 as usize].is_some() {
                    stack.pop();
                    continue;
                }
                let n = self.arena.node(t);
                let open = stack.len();
                stack.extend(n.children().filter(|c| val[c.0 as usize].is_none()));
                if stack.len() > open {
                    continue;
                }
                let x: Vec<&Bv> = n
                    .children()
                    .filter_map(|c| val[c.0 as usize].as_ref())
                    .collect();
                let r = match n.op {
                    Op::Var => vars[n.args[0] as usize].clone(),
                    Op::Const => self
                        .arena
                        .value(t)
                        .unwrap_or_else(|| unreachable!("a constant has a value")),
                    op => apply(op, n.width, n.args[1], &x),
                };
                val[t.0 as usize] = Some(r);
                count += 1;
            }
            if let Some(x) = &val[root.0 as usize] {
                vars[v as usize] = x.clone();
            }
        }
        count
    }

    fn is_false(&self) -> bool {
        self.assertions
            .iter()
            .any(|&t| self.arena.value(t).is_some_and(|v| v.is_zero()))
    }

    /// Splits conjunctions and removes repeats and true assertions.
    fn flatten(&mut self) {
        let mut stack: Vec<TermId> = self.assertions.drain(..).rev().collect();
        let mut seen = vec![false; self.arena.len()];
        while let Some(t) = stack.pop() {
            if std::mem::replace(&mut seen[t.0 as usize], true) {
                continue;
            }
            let n = self.arena.node(t);
            match n.op {
                Op::And => stack.extend([TermId(n.args[1]), TermId(n.args[0])]),
                Op::Const if self.arena.value(t).is_some_and(|v| v.is_one()) => {}
                _ => self.assertions.push(t),
            }
        }
        if self.is_false() {
            self.assertions = vec![self.arena.truth(false)];
        }
    }

    /// Rebuilds the terms under `roots` with `map` applied to each term below.
    fn rebuild(&mut self, roots: &[TermId], map: &mut Vec<Option<TermId>>, norm: bool) {
        let mut stack = roots.to_vec();
        while let Some(&t) = stack.last() {
            if self.arena.too_large().is_some() {
                return;
            }
            map.resize(self.arena.len(), None);
            if map[t.0 as usize].is_some() {
                stack.pop();
                continue;
            }
            let n = self.arena.node(t);
            let open = stack.len();
            stack.extend(n.children().filter(|c| map[c.0 as usize].is_none()));
            if stack.len() == open {
                stack.pop();
                let mut r = self.remake(t, map);
                if norm {
                    let m = self.arena.node(r);
                    if m.op == Op::Eq
                        && let Some(e) =
                            self.norm
                                .eq(&mut self.arena, TermId(m.args[0]), TermId(m.args[1]))
                    {
                        r = e;
                    }
                }
                map.resize(self.arena.len(), None);
                map[t.0 as usize] = Some(r);
            }
        }
    }

    /// The term with its operands replaced.
    fn remake(&mut self, t: TermId, map: &[Option<TermId>]) -> TermId {
        let n = self.arena.node(t);
        if n.op.arity() == 0 {
            return t;
        }
        let at = |c: TermId| map.get(c.0 as usize).copied().flatten().unwrap_or(c);
        let x: Vec<TermId> = n.children().map(at).collect();
        self.arena.mk(n.op, n.width, n.args[1], &x)
    }

    /// The variable and the term of an assertion that defines a variable. Of two variables that
    /// are equal, the one without a definition in `def` is defined: many variables that are equal
    /// to one are all replaced in one round.
    fn definition(
        &mut self,
        t: TermId,
        owners: &[u8],
        def: &[Option<(TermId, usize)>],
    ) -> Option<(TermId, TermId)> {
        let n = self.arena.node(t);
        let is_var = |s: &Self, t: TermId| s.arena.node(t).op == Op::Var;
        let free = |s: &Self, t: TermId| is_var(s, t) && def[t.0 as usize].is_none();
        let p = TermId(n.args[0]);
        match n.op {
            Op::Var => Some((t, self.arena.truth(true))),
            Op::Not if is_var(self, p) => Some((p, self.arena.truth(false))),
            // A 1 bit equality is the complement of an exclusive or.
            Op::Not if self.arena.node(p).op == Op::Xor => {
                let m = self.arena.node(p);
                let (x, y) = (TermId(m.args[0]), TermId(m.args[1]));
                [(x, y), (y, x)].into_iter().find(|&(x, _)| free(self, x))
            }
            // A disequality with a variable that only it uses: any value but one satisfies it.
            Op::Not if self.arena.node(p).op == Op::Eq => {
                let m = self.arena.node(p);
                let (x, y) = (TermId(m.args[0]), TermId(m.args[1]));
                let (v, root) = self.norm.solve(&mut self.arena, x, y)?;
                if owners.get(v.0 as usize) != Some(&1) {
                    return None;
                }
                let one = self.arena.small(self.arena.width(v), 1);
                Some((v, self.arena.mk_add(one, root)))
            }
            Op::Xor => {
                let q = TermId(n.args[1]);
                let (x, y) = [(p, q), (q, p)].into_iter().find(|&(x, _)| free(self, x))?;
                Some((x, self.arena.mk_not(y)))
            }
            Op::Eq => {
                let q = TermId(n.args[1]);
                let direct = [(p, q), (q, p)].into_iter().find(|&(x, _)| free(self, x));
                direct.or_else(|| self.norm.solve(&mut self.arena, p, q))
            }
            _ => None,
        }
    }

    /// For each term, the number of assertions that reach it, at most 2. Empty when no assertion
    /// is a disequality of words, the one use of it.
    fn owners(&self) -> Vec<u8> {
        let wide_neq = |t: &TermId| {
            let n = self.arena.node(*t);
            n.op == Op::Not
                && self.arena.node(TermId(n.args[0])).op == Op::Eq
                && self
                    .arena
                    .width(TermId(self.arena.node(TermId(n.args[0])).args[0]))
                    > 1
        };
        if !self.assertions.iter().any(wide_neq) {
            return Vec::new();
        }
        let mut count = vec![0u8; self.arena.len()];
        let mut stamp = vec![0u32; self.arena.len()];
        for (i, &r) in self.assertions.iter().enumerate() {
            let mut stack = vec![r];
            while let Some(t) = stack.pop() {
                if std::mem::replace(&mut stamp[t.0 as usize], i as u32 + 1) == i as u32 + 1 {
                    continue;
                }
                // Two assertions that reach a term reach all below it, so the walk ends there and
                // visits each term at most twice.
                if count[t.0 as usize] == 2 {
                    continue;
                }
                count[t.0 as usize] += 1;
                stack.extend(self.arena.node(t).children());
            }
        }
        count
    }

    /// Drops definitions until none uses its own variable through the others, and returns the
    /// variables that keep theirs, operands first.
    ///
    /// State 1 is a term on the path of the walk. A cycle closes at a variable on the path, whose
    /// definition is dropped, or at another term on it. The second kind is found by `low`: the
    /// first term on the path that a finished term reaches. A definition that reaches one is
    /// dropped.
    fn drop_cycles(&self, vars: &[TermId], def: &mut [Option<(TermId, usize)>]) -> Vec<TermId> {
        let mut state = vec![0u8; self.arena.len()];
        let mut low = vec![NO_TERM; self.arena.len()];
        // The number of each term in the order of the walk, which grows along the path.
        let mut number = vec![0u32; self.arena.len()];
        let mut next = 0;
        let mut order = Vec::new();
        for &v in vars {
            let mut stack = vec![v];
            while let Some(&t) = stack.last() {
                let i = t.0 as usize;
                let below = def[i].map(|(d, _)| d);
                let kids = self.arena.node(t).children().chain(below);
                match state[i] {
                    0 => {
                        state[i] = 1;
                        number[i] = next;
                        next += 1;
                        for c in kids {
                            match state[c.0 as usize] {
                                0 => stack.push(c),
                                1 if self.arena.node(c).op == Op::Var => def[c.0 as usize] = None,
                                _ => {}
                            }
                        }
                    }
                    1 => {
                        stack.pop();
                        state[i] = 2;
                        let first = kids
                            .filter_map(|c| match state[c.0 as usize] {
                                1 if self.arena.node(c).op != Op::Var => Some(c.0),
                                2 => Some(low[c.0 as usize])
                                    .filter(|&l| l != NO_TERM && state[l as usize] == 1),
                                _ => None,
                            })
                            .min_by_key(|&c| number[c as usize]);
                        if self.arena.node(t).op != Op::Var {
                            low[i] = first.unwrap_or(NO_TERM);
                        } else if first.is_some() {
                            def[i] = None;
                        } else if def[i].is_some() {
                            order.push(t);
                        }
                    }
                    _ => {
                        stack.pop();
                    }
                }
            }
        }
        order
    }

    /// Replaces the variables that an assertion defines.
    fn substitute(&mut self) -> bool {
        // The definition of each variable, by its term, and the assertion it came from.
        let mut def: Vec<Option<(TermId, usize)>> = vec![None; self.arena.len()];
        let mut vars = Vec::new();
        let owners = self.owners();
        for (i, t) in self.assertions.clone().into_iter().enumerate() {
            if let Some((v, d)) = self.definition(t, &owners, &def)
                && def[v.0 as usize].is_none()
            {
                def[v.0 as usize] = Some((d, i));
                vars.push(v);
            }
        }
        if vars.is_empty() {
            return false;
        }
        def.resize(self.arena.len(), None);
        let order = self.drop_cycles(&vars, &mut def);
        // Operands come first in `order`, so a definition is rebuilt after the ones it uses.
        let mut map: Vec<Option<TermId>> = vec![None; self.arena.len()];
        let mut used = vec![false; self.assertions.len()];
        let mut done = Vec::new();
        for v in order {
            let Some((d, i)) = def[v.0 as usize] else {
                continue;
            };
            self.rebuild(&[d], &mut map, false);
            let r = map[d.0 as usize].unwrap_or(d);
            map[v.0 as usize] = Some(r);
            used[i] = true;
            done.push((self.arena.node(v).args[0], r));
        }
        if done.is_empty() {
            return false;
        }
        // The rebuilt definitions use no variable of this round, so their order is free.
        self.replaced.extend(done);
        let mut keep = used.iter().map(|u| !u);
        self.assertions.retain(|_| keep.next().unwrap_or(true));
        let roots = self.assertions.clone();
        self.rebuild(&roots, &mut map, false);
        for t in &mut self.assertions {
            *t = map[t.0 as usize].unwrap_or(*t);
        }
        true
    }

    /// Writes each equality of sums and products in normal form.
    fn normalize(&mut self) -> bool {
        let mut map: Vec<Option<TermId>> = vec![None; self.arena.len()];
        let roots = self.assertions.clone();
        self.rebuild(&roots, &mut map, true);
        let mut changed = false;
        for t in &mut self.assertions {
            let r = map[t.0 as usize].unwrap_or(*t);
            changed |= r != *t;
            *t = r;
        }
        changed
    }

    /// Replaces each assertion by 1 where another assertion uses it. An assertion only changes
    /// by assertions that are strictly inside it, so the argument is not circular.
    fn embed(&mut self) -> bool {
        let mut map: Vec<Option<TermId>> = vec![None; self.arena.len()];
        let (yes, no) = (self.arena.truth(true), self.arena.truth(false));
        map.resize(self.arena.len(), None);
        let inner = |a: &Arena, t: TermId| {
            let n = a.node(t);
            if n.op == Op::Not {
                (TermId(n.args[0]), true)
            } else {
                (t, false)
            }
        };
        for &t in &self.assertions {
            let (p, neg) = inner(&self.arena, t);
            if self.arena.node(p).op != Op::Const {
                map[p.0 as usize] = Some(if neg { no } else { yes });
            }
        }
        let mut changed = false;
        for i in 0..self.assertions.len() {
            let t = self.assertions[i];
            let (p, neg) = inner(&self.arena, t);
            let kids: Vec<TermId> = self.arena.node(p).children().collect();
            self.rebuild(&kids, &mut map, false);
            let r = self.remake(p, &map);
            let r = if neg { self.arena.mk_not(r) } else { r };
            changed |= r != t;
            self.assertions[i] = r;
        }
        changed
    }
}

/// Rewrites a formula.
///
/// When a count of the terms goes over its limit, the rewriting stops at the next term and the
/// result is partial: the caller reads [`Arena::too_large`] of its arena.
#[must_use]
pub fn simplify(a: &Arena, assertions: &[TermId]) -> Simplified {
    simplify_with(a, assertions, a.caps())
}

/// [`simplify`] with the limits `caps` for the new terms.
#[must_use]
pub fn simplify_with(a: &Arena, assertions: &[TermId], caps: Caps) -> Simplified {
    let mut arena = a.with_same_vars();
    arena.set_caps(caps);
    let mut s = Simplified {
        arena,
        assertions: Vec::new(),
        replaced: Vec::new(),
        rounds: 0,
        norm: Normalizer::default(),
    };
    let mut map: Vec<Option<TermId>> = vec![None; a.len()];
    let get = |map: &[Option<TermId>], t: TermId| {
        map[t.0 as usize].unwrap_or_else(|| unreachable!("operands come first"))
    };
    for t in a.cone(assertions) {
        if s.arena.too_large().is_some() {
            return s;
        }
        let n = a.node(t);
        let r = match n.op {
            Op::Var => s.arena.var_term(n.args[0]),
            Op::Const => match a.value(t) {
                Some(v) => s.arena.constant(&v),
                None => unreachable!("a constant has a value"),
            },
            op => {
                let x: Vec<TermId> = n.children().map(|c| get(&map, c)).collect();
                s.arena.mk(op, n.width, n.args[1], &x)
            }
        };
        map[t.0 as usize] = Some(r);
    }
    s.assertions = assertions.iter().map(|&t| get(&map, t)).collect();
    s.flatten();
    while s.rounds < ROUNDS && !s.is_false() && s.arena.too_large().is_none() {
        s.rounds += 1;
        let mut changed = s.substitute();
        s.flatten();
        if !s.is_false() {
            changed |= s.normalize();
            s.flatten();
        }
        if !s.is_false() {
            changed |= s.embed();
            s.flatten();
        }
        if !changed {
            break;
        }
    }
    s
}
