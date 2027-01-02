//! The proof of a section: a list of equalities, each checked from those before it.
//!
//! [`Proof::new`] makes the classes that the whole list gives, and keeps for each merge the number of
//! its step. So the classes before step `k` can be read at any time ([`Proof::find`]), and the steps
//! are checked in any order and in parallel. Step `k` is checked under the assumption that the
//! steps before it hold. When every check succeeds, all steps hold, by induction over the list.
//!
//! A check never reads a class of its own step or a later one. What it finds:
//!
//! - [`Rule::Hash`]: the two gates have one kind and equal operands, or an identity of one gate.
//! - [`Rule::Table`]: equal truth tables over the points of the cut, by its gates. A step without
//!   them goes to the solver.
//! - [`Rule::Parity`]: the sum over GF(2) of the two literals, the equations of the gates and the
//!   rest is 0. That the rest is 0 goes to the solver.
//! - [`Rule::Word`]: the word is checked once ([`Proof::word`]): its polynomial is 0, and its adders
//!   go to the solver.
//! - [`Rule::Sat`]: goes to the solver (`super::cnf`).

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;

use super::file::{Cut, Linear, Parity, Rule, Section, Step, Word};
use super::logic::{FALSE, Lit, Logic, Shape, TRUE, node, shape};
use super::poly::{Int, MAX_BITS, Poly};

/// The step of a node that no step merges.
const NEVER: u32 = u32::MAX;

/// What is left of a step for the solver.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Question {
    /// The two literals of the step are equal.
    Equal,
    /// The rest of this parity is 0.
    Rest(u32),
}

/// A section with the classes of its proof.
pub(super) struct Proof<'a> {
    pub(super) section: &'a Section,
    pub(super) logic: Logic,
    /// For each node an equal literal of an earlier node, itself for the first of a class.
    to: Vec<Lit>,
    /// The step that says so.
    at: Vec<u32>,
}

/// The bits of a truth table over six points where point `i` is 1.
const POINT: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

fn flipped(table: u64, l: Lit) -> u64 {
    if l & 1 == 1 { !table } else { table }
}

impl<'a> Proof<'a> {
    /// Reads the graph of a section and merges what its steps say.
    ///
    /// # Errors
    /// A step that makes a node equal to its complement, or a graph that is too large.
    pub(super) fn new(section: &'a Section) -> Result<Proof<'a>, String> {
        let mut logic = Logic::new();
        for k in 0..section.leaves.len() {
            let k = u32::try_from(k).ok();
            k.and_then(|k| logic.leaf(k)).ok_or("too many nodes")?;
        }
        for (xor, of) in &section.gates {
            logic.add(*xor, *of).ok_or("a gate reads a later node")?;
        }
        if section.steps.len() >= NEVER as usize {
            return Err("too many steps".to_owned());
        }
        let end = logic.end();
        let mut p = Proof {
            section,
            logic,
            to: (0..end).map(|n| n << 1).collect(),
            at: vec![NEVER; end as usize],
        };
        for (s, k) in section.steps.iter().zip(0..) {
            if node(s.a) >= end || node(s.b) >= end {
                return Err(format!("step {k} is about no node"));
            }
            let (a, b) = (p.find(s.a, k), p.find(s.b, k));
            if a == b ^ 1 {
                return Err(format!("step {k} makes a node equal to its complement"));
            }
            if a != b {
                let (hi, lo) = (a.max(b), a.min(b));
                p.to[node(hi) as usize] = lo ^ (hi & 1);
                p.at[node(hi) as usize] = k;
            }
        }
        Ok(p)
    }

    /// The first literal of the class of `l` by the steps before `t`.
    pub(super) fn find(&self, mut l: Lit, t: u32) -> Lit {
        while self.at[node(l) as usize] < t {
            l = self.to[node(l) as usize] ^ (l & 1);
        }
        l
    }

    /// The number of steps.
    pub(super) fn len(&self) -> u32 {
        u32::try_from(self.section.steps.len()).unwrap_or(NEVER)
    }

    fn shape(&self, n: u32, t: u32) -> Option<Shape> {
        let (xor, [a, b]) = self.logic.gate(n)?;
        Some(shape(xor, self.find(a, t), self.find(b, t)))
    }

    /// Checks step `k`. `Some` says what the solver has to say.
    ///
    /// # Errors
    /// Why the step is refused.
    pub(super) fn step(&self, k: u32) -> Result<Option<Question>, String> {
        let s = self.section.steps[k as usize];
        if self.find(s.a, k) == self.find(s.b, k) {
            return Ok(None);
        }
        let ok = match s.by {
            Rule::Hash(g) => self.hash(s, g, k),
            Rule::Table(c) => {
                // Classes that later steps joined can hide the match from the points. The solver
                // decides then, as for any other pair.
                if !self.tables(s, &self.section.cuts[c as usize], k) {
                    return Ok(Some(Question::Equal));
                }
                true
            }
            Rule::Sat => return Ok(Some(Question::Equal)),
            Rule::Parity(p) => {
                let by = &self.section.parities[p as usize];
                if self.parity(s, by, k) {
                    return Ok((!by.rest.is_empty()).then_some(Question::Rest(p)));
                }
                false
            }
            Rule::Word(w) => {
                let w = &self.section.words[w as usize];
                w.after <= k && w.bits.contains(&[s.a, s.b])
            }
        };
        if ok {
            Ok(None)
        } else {
            Err(format!("step {k} does not follow by {:?}", s.by))
        }
    }

    /// Whether the structure of the gate of `a` gives `b`: by an identity, or by gate `g`, which is
    /// in the class of `b`.
    fn hash(&self, s: Step, g: u32, k: u32) -> bool {
        let want = self.find(s.b, k) ^ (s.a & 1);
        let Some(mine) = self.shape(node(s.a), k) else {
            return false;
        };
        if g == 0 {
            return mine == Shape::Is(want);
        }
        let flip = match (mine, self.shape(g, k)) {
            (Shape::Is(p), Some(Shape::Is(q))) if p | 1 == q | 1 => p ^ q,
            (Shape::Gate(p, e), Some(Shape::Gate(q, f))) if p == q => e ^ f,
            _ => return false,
        };
        self.find(g << 1 | flip, k) == want
    }

    /// Whether the two literals of step `s` have one truth table over the points of `cut`.
    fn tables(&self, s: Step, cut: &Cut, t: u32) -> bool {
        let [a, b] = [(s.a, 0), (s.b, 1)].map(|(l, k)| self.table(l, cut, &cut.gates[k], t));
        a.is_some() && a == b
    }

    /// The truth table of `l` over the points of `cut` by the gates `list`. `None` when one of them
    /// reads something else.
    fn table(&self, l: Lit, cut: &Cut, list: &[u32], t: u32) -> Option<u64> {
        // The table of a node by itself, and of the first node of a class.
        let mut own: FxHashMap<u32, u64> = FxHashMap::default();
        let mut first: FxHashMap<u32, u64> = FxHashMap::from_iter([(0, 0)]);
        for (k, p) in cut.points.iter().enumerate() {
            let l = self.find(p << 1, t);
            first.entry(node(l)).or_insert(flipped(*POINT.get(k)?, l));
        }
        let get = |own: &FxHashMap<u32, u64>, first: &FxHashMap<u32, u64>, l: Lit| {
            if let Some(x) = own.get(&node(l)) {
                return Some(flipped(*x, l));
            }
            let l = self.find(l, t);
            first.get(&node(l)).map(|x| flipped(*x, l))
        };
        for n in list {
            let (xor, [a, b]) = self.logic.gate(*n)?;
            let (a, b) = (get(&own, &first, a)?, get(&own, &first, b)?);
            let x = if xor { a ^ b } else { a & b };
            own.insert(*n, x);
            let l = self.find(n << 1, t);
            first.entry(node(l)).or_insert(flipped(x, l));
        }
        get(&own, &first, l)
    }

    /// Whether the literals of step `s`, the equations and the rest have the sum 0 over GF(2).
    fn parity(&self, s: Step, by: &Parity, k: u32) -> bool {
        let mut sum = Sum {
            proof: self,
            t: k,
            odd: BTreeMap::new(),
        };
        sum.add(s.a);
        sum.add(s.b);
        by.gates.iter().all(|e| sum.equation(*e).is_some()) && {
            for [x, y] in &by.rest {
                sum.product(*x, *y);
            }
            sum.odd.values().all(|odd| !odd)
        }
    }

    /// Checks what a word says about its bits: the sum of `2^i (a_i - b_i)` minus the multiples of
    /// the equations of its adders is 0 modulo `2^w`. The adders themselves go to the solver.
    ///
    /// # Errors
    /// Why the word is refused.
    pub(super) fn word(&self, w: &Word) -> Result<(), String> {
        let (n, t) = (w.bits.len(), w.after);
        if n == 0 || n > MAX_BITS || t > self.len() {
            return Err("a word without bits, with too many, or with later steps".to_owned());
        }
        let find = |l: Lit| self.find(l, t);
        let mut p = Poly::new(n);
        for (i, [a, b]) in w.bits.iter().enumerate() {
            p.literal(find(*a), Int::bit(i));
            p.literal(find(*b), Int::bit(i).negated());
        }
        for a in &w.adders {
            if node(find(a.gate << 1)) != node(find(a.out)) {
                return Err("an adder is shown by another gate".to_owned());
            }
            let times = Int(a.times);
            let of = a.of.map(find);
            // `out - x - y - z + 2 M(x, y, z)` for a sum, `out - M(x, y, z)` for a carry.
            p.literal(find(a.out), times.negated());
            if a.carry {
                p.majority(of, times);
            } else {
                for l in of {
                    p.literal(l, times);
                }
                p.majority(of, times.doubled().negated());
            }
        }
        let gate = |n: u32| {
            let (xor, of) = self.logic.gate(n)?;
            Some((xor, of.map(find)))
        };
        if p.vanishes(gate) {
            Ok(())
        } else {
            Err("the equations of a word are not the difference of its bits".to_owned())
        }
    }
}

/// A sum over GF(2) of products of two literals, by how often each occurs. A literal is its product
/// with 1, and a complement adds the constant.
struct Sum<'a> {
    proof: &'a Proof<'a>,
    t: u32,
    odd: BTreeMap<(Lit, Lit), bool>,
}

impl Sum<'_> {
    fn flip(&mut self, key: (Lit, Lit)) {
        let odd = self.odd.entry(key).or_default();
        *odd = !*odd;
    }

    fn add(&mut self, l: Lit) {
        let l = self.proof.find(l, self.t);
        if l & 1 == 1 {
            self.flip((TRUE, TRUE));
        }
        if l & !1 != FALSE {
            self.flip((TRUE, l & !1));
        }
    }

    fn product(&mut self, a: Lit, b: Lit) {
        let (a, b) = (self.proof.find(a, self.t), self.proof.find(b, self.t));
        match shape(false, a, b) {
            Shape::Is(l) => self.add(l),
            Shape::Gate((_, a, b), _) => self.flip((a, b)),
        }
    }

    /// The operands of AND gate `n`.
    fn and(&self, n: u32) -> Option<[Lit; 2]> {
        match self.proof.logic.gate(n)? {
            (false, of) => Some(of.map(|l| self.proof.find(l, self.t))),
            _ => None,
        }
    }

    /// Adds an equation, a sum that is 0. `None` when a gate is not what the equation says.
    fn equation(&mut self, e: Linear) -> Option<()> {
        let logic = &self.proof.logic;
        match e {
            Linear::Xor(g) => {
                let (true, [a, b]) = logic.gate(g)? else {
                    return None;
                };
                self.add(g << 1);
                self.add(a);
                self.add(b);
            }
            Linear::And(g) => {
                let [a, b] = self.and(g)?;
                self.add(g << 1);
                self.product(a, b);
            }
            Linear::XorOfAnds { g, on, off } => {
                let of = self.selects(g, on, off)?;
                let [s, _, q] = of.into_iter().find(|[_, p, q]| *p == q ^ 1)?;
                self.add(g << 1 | 1);
                self.add(q);
                self.add(s);
            }
            Linear::Mux { g, on, off, data } => {
                let of = self.selects(g, on, off)?;
                let (true, [u, v]) = logic.gate(data)? else {
                    return None;
                };
                let [u, v] = [u, v].map(|l| self.proof.find(l, self.t));
                let d = self.proof.find(data << 1, self.t);
                // `p` is `u ^ v`, and `q` is one of the two.
                let (s, q, r) = of.into_iter().find_map(|[s, p, q]| {
                    let both = [(u, v), (v, u)];
                    let (u, v) = both.into_iter().find(|(u, _)| node(*u) == node(q))?;
                    // `r = p ^ q = u ^ v ^ (d ^ p) ^ q`.
                    (node(p) == node(d)).then_some((s, q, v ^ ((p ^ d ^ u ^ q) & 1)))
                })?;
                self.add(g << 1 | 1);
                self.add(q);
                self.product(s, r);
            }
        }
        Some(())
    }

    /// `[s, p, q]` in every way in which gate `g` is `!(s & p) & !(!s & q)`, with `s & p` at `on` and
    /// `!s & q` at `off`.
    fn selects(&self, g: u32, on: u32, off: u32) -> Option<Vec<[Lit; 3]>> {
        let [a, b] = self.and(g)?;
        let [x, y] = [on, off].map(|n| self.proof.find(n << 1 | 1, self.t));
        if (a, b) != (x, y) && (a, b) != (y, x) {
            return None;
        }
        let ([a, b], [c, d]) = (self.and(on)?, self.and(off)?);
        let all = [[a, b, c, d], [a, b, d, c], [b, a, c, d], [b, a, d, c]];
        let of = all.into_iter().filter(|[s, _, t, _]| *s == t ^ 1);
        Some(of.map(|[s, p, _, q]| [s, p, q]).collect())
    }
}
