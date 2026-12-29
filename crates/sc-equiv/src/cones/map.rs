//! The register map: what stands for each gold register bit in a state of the netlist.
//!
//! An entry is a flop of the netlist, its complement, or a constant. Several bits may name one
//! flop, so a register that synthesis merged or found constant is an entry and needs no lemma.
//! The entries come from the names, then from the record of synthesis, then from simulation
//! ([`super::guess`]). Nothing here is trusted: a wrong entry gives a point that does not hold. A bit
//! without an entry is a free variable of the points, and the run says how many there are.
//!
//! A flop of the netlist can have an entry too: another flop, its complement, or a constant. The
//! netlist may read one where gold reads the other, because synthesis proved for the reachable states
//! that two registers are equal and kept both. The record names the two gold bits, and the entries of
//! these give the flops. An entry of a gold bit reads through the entry of its flop.
//!
//! Cost: linear in the names and the entries of the record.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use sc_equiv_aig::Lit;
use sc_equiv_aig::aig::Latch;
use sc_equiv_model::step::Step;
use sc_equiv_search::candidate::Candidate;
use sc_equiv_search::names::{dotted, name_pairs};
use sc_equiv_search::record::{Record, seeds_of};
use sc_equiv_search::regpair::register_pairs;

use super::facts::Fact;
use super::wrong::Without;

/// Where an entry comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Source {
    /// The names of the register bits.
    Name,
    /// The record of synthesis.
    Record,
    /// Simulation, see [`super::guess`].
    Samples,
    /// A seeded error of a test.
    Seeded,
}

impl Source {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Record => "record",
            Self::Samples => "samples",
            Self::Seeded => "seeded",
        }
    }
}

/// One entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Entry {
    /// A register bit of the netlist, its complement, or a constant.
    pub(super) to: Lit,
    pub(super) source: Source,
}

/// What an entry of the record says: `a` and `b` are equal. `a` is a gold register bit, `b` another one,
/// its complement or a constant.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Line {
    /// The position in [`Record::entries`].
    pub(super) at: usize,
    pub(super) a: Lit,
    pub(super) b: Lit,
}

/// A fact that the claims assume, which is a claim itself.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub(super) fact: Fact,
    /// The next values of its flops ([`Step::next_of`]).
    pub(super) next: Vec<Lit>,
    /// The same in a step without the edge of the one clock.
    pub(super) rest: Vec<Lit>,
    /// Where it comes from, for a reader.
    pub(super) source: String,
}

/// The map, by position in [`Step::gold`].
#[derive(Clone, Debug)]
pub(super) struct RegisterMap {
    entries: Vec<Option<Entry>>,
    /// By variable: the position of a gold register bit plus one, 0 for any other variable.
    at: Vec<u32>,
    /// The entries of flops of the netlist, by variable. None names a flop with an entry.
    flops: BTreeMap<u32, Entry>,
    facts: Vec<Held>,
    /// For each flop of a fact, by variable, the fact and the position there.
    fact_at: BTreeMap<u32, (usize, usize)>,
}

/// `to`, or its complement.
fn flip(to: Lit, not: bool) -> Lit {
    if not { !to } else { to }
}

impl RegisterMap {
    /// The map without an entry.
    pub(super) fn empty(step: &Step) -> RegisterMap {
        let mut at = vec![0; step.aig.num_vars() as usize + 1];
        for (g, k) in step.gold.iter().zip(1..) {
            at[g.latch.var() as usize] = k;
        }
        RegisterMap {
            entries: vec![None; step.gold.len()],
            at,
            flops: BTreeMap::new(),
            facts: Vec::new(),
            fact_at: BTreeMap::new(),
        }
    }

    /// The facts that the claims assume.
    pub(super) fn facts(&self) -> &[Held] {
        &self.facts
    }

    /// Puts `facts` in place of the facts. No two of them name one flop, and none a flop with an entry.
    pub(super) fn set_facts(&mut self, step: &Step, facts: Vec<(Fact, String)>) {
        self.fact_at.clear();
        for ((f, _), k) in facts.iter().zip(0..) {
            let flops = f.flops.iter().zip(0..);
            self.fact_at.extend(flops.map(|(v, at)| (*v, (k, at))));
        }
        let held = |(fact, source): (Fact, String)| {
            let next = |v: &u32| step.next_of(*v).unwrap_or(Lit::FALSE);
            let rest = |v: &u32| step.rest_of(*v).unwrap_or(Lit::FALSE);
            Held {
                next: fact.flops.iter().map(next).collect(),
                rest: fact.flops.iter().map(rest).collect(),
                fact,
                source,
            }
        };
        self.facts = facts.into_iter().map(held).collect();
    }

    /// The fact about the flop of variable `v`, and the position of the flop there.
    pub(super) fn fact_at(&self, v: u32) -> Option<(usize, usize)> {
        self.fact_at.get(&v).copied()
    }

    /// The fact that a claim reads with variable `v`, as the flop itself or as what stands for it.
    pub(super) fn fact_of(&self, v: u32) -> Option<usize> {
        if self.facts.is_empty() {
            return None;
        }
        let v = self.stands_for(v).map_or(v, Lit::var);
        Some(self.fact_at(v)?.0)
    }

    /// The same map on `to`, another encoding of the designs of `from`, without the entries of flops and
    /// without facts.
    pub(super) fn carry(&self, from: &Step, to: &Step) -> RegisterMap {
        let at: BTreeMap<u32, usize> = from.imp.iter().map(|l| l.var()).zip(0..).collect();
        let mut out = RegisterMap::empty(to);
        for (new, e) in out.entries.iter_mut().zip(&self.entries) {
            *new = e.map(|e| match at.get(&e.to.var()) {
                Some(k) => Entry {
                    to: Lit::new(to.imp[*k].var(), e.to.is_negated()),
                    ..e
                },
                None => e,
            });
        }
        out
    }

    /// The gold register bit of variable `v`, by position in [`Step::gold`].
    pub(super) fn bit(&self, v: u32) -> Option<usize> {
        (self.at[v as usize] as usize).checked_sub(1)
    }

    /// The entry of a gold register bit. It names no flop with an entry.
    pub(super) fn entry(&self, bit: usize) -> Option<Entry> {
        self.entries[bit].map(|e| Entry {
            to: self.through(e.to),
            ..e
        })
    }

    /// The entry of a gold register bit as its source gives it: it can name a flop with an entry.
    pub(super) fn named(&self, bit: usize) -> Option<Entry> {
        self.entries[bit]
    }

    /// The entry of the flop of variable `v`.
    pub(super) fn flop(&self, v: u32) -> Option<Entry> {
        self.flops.get(&v).copied()
    }

    /// The flops with an entry, by variable.
    pub(super) fn flops(&self) -> impl Iterator<Item = (u32, Entry)> + '_ {
        self.flops.iter().map(|(v, e)| (*v, *e))
    }

    /// `l` read through the entry of its flop.
    fn through(&self, l: Lit) -> Lit {
        self.flop(l.var()).map_or(l, |e| flip(e.to, l.is_negated()))
    }

    /// What stands for variable `v` when it is a register bit with an entry.
    pub(super) fn stands_for(&self, v: u32) -> Option<Lit> {
        match self.bit(v) {
            Some(k) => Some(self.entry(k)?.to),
            None => Some(self.flop(v)?.to),
        }
    }

    pub(super) fn without_entry(&self) -> usize {
        self.entries.iter().filter(|e| e.is_none()).count()
    }

    pub(super) fn remove(&mut self, bit: usize) {
        self.entries[bit] = None;
    }

    /// Takes the entries of the flops of the variables `gone` out, and gives the gold register bits
    /// whose entry was read through one of them.
    pub(super) fn remove_flops(&mut self, gone: &BTreeSet<u32>) -> Vec<usize> {
        self.flops.retain(|v, _| !gone.contains(v));
        let names = |e: &Option<Entry>| e.is_some_and(|e| gone.contains(&e.to.var()));
        (0..self.entries.len())
            .filter(|k| names(&self.entries[*k]))
            .collect()
    }

    pub(super) fn without_flops(&self) -> RegisterMap {
        RegisterMap {
            flops: BTreeMap::new(),
            facts: Vec::new(),
            fact_at: BTreeMap::new(),
            ..self.clone()
        }
    }

    /// Says for each pair that the two flops, or a flop and a constant, are equal in every state. The one
    /// with the lowest variable stands for all that are equal.
    pub(super) fn join_flops(&mut self, pairs: &[(Lit, Lit)], source: Source) {
        for &(a, b) in pairs {
            let (a, b) = (self.last(a), self.last(b));
            if a.var() == b.var() {
                continue;
            }
            let (keep, gone) = if a.var() < b.var() { (a, b) } else { (b, a) };
            let to = flip(keep, gone.is_negated());
            self.flops.insert(gone.var(), Entry { to, source });
        }
        // An entry names a lower variable, so the entry of that is final when it is read.
        let all: Vec<u32> = self.flops.keys().copied().collect();
        for v in all {
            let to = self.flops[&v].to;
            let to = self.through(to);
            if let Some(e) = self.flops.get_mut(&v) {
                e.to = to;
            }
        }
    }

    /// The end of the entries from `l`, which are made shorter on the way.
    fn last(&mut self, mut l: Lit) -> Lit {
        while let Some(e) = self.flop(l.var()) {
            let next = self.through(e.to);
            self.flops.insert(l.var(), Entry { to: next, ..e });
            l = flip(next, l.is_negated());
        }
        l
    }

    /// Puts an entry in place of any other one.
    pub(super) fn set(&mut self, bit: usize, entry: Entry) {
        self.entries[bit] = Some(entry);
    }

    /// Adds an entry for the gold register bit `gold` when it has none. `to` must be a register
    /// bit of the netlist or a constant; anything else is left out.
    fn add(&mut self, step: &Step, gold: Lit, to: Lit, source: Source) -> bool {
        let Some(bit) = self.bit(gold.var()) else {
            return false;
        };
        let flop = to.var() > step.gold_end && super::view::next_of(&step.aig, to.var()).is_some();
        if self.entries[bit].is_some() || !(to.is_const() || flop) {
            return false;
        }
        let to = if gold.is_negated() { !to } else { to };
        self.entries[bit] = Some(Entry { to, source });
        true
    }

    /// Adds the entries of the names of the registers, of the name table and of the record but those in `without`. Returns what the lines
    /// of the record say, without those.
    pub(super) fn add_named(
        &mut self,
        step: &Step,
        record: Option<&Record>,
        without: &Without,
    ) -> Vec<Line> {
        let names = &step.names;
        let inverted = |id| Some(names.is_inverted(id));
        let pairs = name_pairs(&step.aig, names)
            .into_iter()
            .filter(|c| match c {
                // The name of a flop that is read through its inverted output is the name of the
                // complement: the register pairs have the polarity.
                Candidate::Equal(_, i) => !is_inverted(step, *i),
                _ => false,
            })
            .collect::<Vec<_>>();
        let regs = register_pairs(&step.aig, names, &inverted);
        // The table can name a register of one bit in a module of its own after the net that it drives, for
        // the flops of a library. In the RTL and the Word IR such a module is a flop of the source, and both have
        // the register under its declared name.
        for (g, i) in same_label(step) {
            let is_out = |k| without.names.contains(&k);
            if !self.bit(g.var()).is_some_and(is_out) {
                self.add(step, g, i, Source::Name);
            }
        }
        for c in regs.iter().chain(&pairs) {
            let (g, i) = match *c {
                Candidate::Equal(g, i) => (g, i),
                Candidate::Inverse(g, i) => (g, !i),
                Candidate::Const(..) => continue,
            };
            let is_out = |k| without.names.contains(&k);
            if !self.bit(g.var()).is_some_and(is_out) {
                self.add(step, g, i, Source::Name);
            }
        }
        let Some(record) = record else {
            return Vec::new();
        };
        let seeds = seeds_of(record, &step.aig, names);
        let of = |list: &[Candidate], at: &[usize]| -> Vec<Line> {
            let line = |(c, at): (&Candidate, &usize)| {
                let (a, b) = match *c {
                    Candidate::Const(l, v) => (l, constant(v)),
                    Candidate::Equal(a, b) => (a, b),
                    Candidate::Inverse(a, b) => (a, !b),
                };
                Line { at: *at, a, b }
            };
            let lines = list.iter().zip(at).map(line);
            lines.filter(|l| !without.lines.contains(&l.at)).collect()
        };
        let mut lines = of(&seeds.consts, &seeds.consts_at);
        let merges = of(&seeds.merges, &seeds.merges_at);
        let mut equal = Vec::new();
        for l in &lines {
            if !self.add(step, l.a, l.b, Source::Record) {
                equal.push((l.a, l.b));
            }
        }
        self.spread(step, &merges);
        equal.extend(merges.iter().map(|l| (l.a, l.b)));
        // What stands for two gold bits that the record says are equal is equal too.
        let of = |l: Lit| {
            if l.is_const() {
                return Some(l);
            }
            Some(flip(self.entries[self.bit(l.var())?]?.to, l.is_negated()))
        };
        let pairs = equal
            .into_iter()
            .filter_map(|(a, b)| Some((of(a)?, of(b)?)));
        let pairs: Vec<(Lit, Lit)> = pairs.collect();
        self.join_flops(&pairs, Source::Record);
        lines.extend(merges);
        lines
    }

    /// Spreads the entries along relations between gold register bits: a bit that is equal to a
    /// bit with an entry, or its complement, gets the same one. Breadth first from the bits with
    /// an entry, so each relation is read at most twice.
    fn spread(&mut self, step: &Step, merges: &[Line]) {
        let mut next: BTreeMap<u32, Vec<(Lit, bool)>> = BTreeMap::new();
        for l in merges {
            let same = l.a.is_negated() == l.b.is_negated();
            for (from, to) in [(l.a, l.b), (l.b, l.a)] {
                let to = Lit::new(to.var(), false);
                next.entry(from.var()).or_default().push((to, same));
            }
        }
        let mut queue: VecDeque<u32> = step
            .gold
            .iter()
            .map(|g| g.latch.var())
            .filter(|v| self.stands_for(*v).is_some() && next.contains_key(v))
            .collect();
        while let Some(v) = queue.pop_front() {
            let Some(to) = self.stands_for(v) else {
                continue;
            };
            for &(u, same) in next.get(&v).map(Vec::as_slice).unwrap_or_default() {
                if self.add(step, u, if same { to } else { !to }, Source::Record) {
                    queue.push_back(u.var());
                }
            }
        }
    }

    /// The flops that stand for other bits of the register of gold bit `bit`, by variable, the
    /// nearest bit first.
    pub(super) fn near(&self, step: &Step, bit: usize) -> Vec<u32> {
        let g = &step.gold[bit];
        let first = bit - g.bit.bit as usize;
        let mut near: Vec<(u32, u32)> = step.gold[first..]
            .iter()
            .zip(first..)
            .take_while(|(o, _)| o.bit.reg == g.bit.reg)
            .filter_map(|(o, k)| {
                let e = self.entries[k]?;
                (!e.to.is_const()).then_some((o.bit.bit.abs_diff(g.bit.bit), e.to.var()))
            })
            .collect();
        near.sort_unstable();
        near.into_iter().map(|n| n.1).collect()
    }
}

/// The name of a register of one bit without its range: `q[3:3]` is `q[3]`.
fn one_bit(name: &str) -> Cow<'_, str> {
    let range = name.strip_suffix(']').and_then(|n| n.rsplit_once('['));
    let range = range.and_then(|(stem, r)| Some((stem, r.split_once(':')?)));
    match range {
        Some((stem, (high, low))) if high == low => Cow::Owned(format!("{stem}[{low}]")),
        _ => Cow::Borrowed(name),
    }
}

/// The bits of gold and of the implementation whose latches have one name in the graph, a name that no
/// other bit of either side has. One side can have the instances of the path as modules and the other as a
/// part of the name, so `/` and `.` read the same. One lookup for each latch.
fn same_label(step: &Step) -> Vec<(Lit, Lit)> {
    let mut of_imp: BTreeMap<String, Option<Lit>> = BTreeMap::new();
    let mut of_gold: BTreeMap<String, u32> = BTreeMap::new();
    let name = |l: &Latch| dotted(&one_bit(&l.name));
    for l in step.aig.latches() {
        if l.var > step.gold_end {
            let one = Lit::new(l.var, false);
            let e = of_imp.entry(name(l));
            e.and_modify(|e| *e = None).or_insert(Some(one));
        } else {
            *of_gold.entry(name(l)).or_default() += 1;
        }
    }
    let gold = step.aig.latches().iter().filter(|l| l.var <= step.gold_end);
    let gold = gold
        .map(|l| (l.var, name(l)))
        .filter(|(_, n)| of_gold[n] == 1);
    gold.filter_map(|(v, n)| Some((Lit::new(v, false), (*of_imp.get(&n)?)?)))
        .collect()
}

/// Whether the name of a register bit is the name of the complement of its value.
fn is_inverted(step: &Step, l: Lit) -> bool {
    match step.aig.node(l.var()) {
        Some(sc_equiv_aig::aig::Node::Latch(id)) => step.names.is_inverted(id),
        _ => false,
    }
}

/// The literal of a constant.
pub(super) fn constant(one: bool) -> Lit {
    if one { Lit::TRUE } else { Lit::FALSE }
}
