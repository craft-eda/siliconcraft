//! Finds the adders of both sides in a flat graph, and the words that they make.
//!
//! Nothing here is trusted: what is found is a guess that `crate::word` proves before it is used.
//!
//! 1. The logic of the open goals is copied as it was given, not read through the merges, with the
//!    node that each merged node stands for beside it ([`Logic`]). A netlist node keeps its own
//!    structure that way, even when a node of the other side stands for it.
//! 2. A sum is a gate that is the XOR of two or three others: the function of a cut of at most
//!    three nodes ([`cuts`]), whatever gates it is made of.
//! 3. A carry is a gate that has the values of the majority of the inputs of a sum, some of them
//!    complemented, on random patterns.
//! 4. A word is a chain of sums where the carry of each bit is an input of the next, and each bit
//!    has a node of the second side with the same values ([`Adders::words`]).
//!
//! Every step goes by structure and values. No name, hint or position is read.
//!
//! The copy, the order of the facts ([`Order`]) and the chains are serial, one pass over the logic
//! each; the cuts, the values and the search for carries, which take most of the time, are
//! parallel over the nodes. The search runs once for a round, before the words, which are tasks.

use std::collections::{BTreeMap, BTreeSet};

use sc_kernel::{map_range, sort_by_key};

use crate::ProveError;
use crate::cone::{Cone, Lit};
use crate::patterns::keyed;
use crate::shared::Word;
use crate::sim::Sim;
use crate::word::Output;

/// The words of patterns that the values of a node are taken from, and those run at once.
const WORDS: u32 = 64;
const BATCH: u32 = 4;

/// The cuts of a node that its readers see at most.
const CUTS: usize = 16;

/// The nodes of one side with the values of one majority that are taken as its carry at most.
const SAME: usize = 8;

/// The gates between the logic of the open goals and a gate over it that is searched too, at most.
const ABOVE: u8 = 6;

/// The chains of one round, and the bits of the shortest and of the longest one.
const MAX_WORDS: usize = 64;
const MIN_BITS: usize = 4;
const MAX_BITS: usize = 256;

/// A level of fewer nodes is run on the calling thread.
const INLINE: usize = 256;

/// No node.
const NONE: u32 = u32::MAX;

/// The logic that is searched, in a numbering of its own. Memory: 32 bytes for each node.
pub(crate) struct Logic {
    /// Per leaf of the whole cone, its leaf in `cone`, [`NONE`] without one.
    leaves: Vec<u32>,
    /// The gates as they were given. It has one side only: `second` tells the sides.
    pub(crate) cone: Cone,
    /// Per node, the node of the whole cone.
    pub(crate) from: Vec<u32>,
    /// Per node, the literal that it stands for.
    pub(crate) to: Vec<Lit>,
    /// The first node of the second side.
    pub(crate) split: u32,
    /// Per node and side, the first node of that side that stands for it, [`NONE`] without one.
    member: Vec<[u32; 2]>,
}

impl Logic {
    /// The logic of `roots` in `cone`, with the nodes that `canon` gives for it.
    pub(crate) fn new(
        cone: &Cone,
        mark: &[bool],
        canon: impl Fn(Lit) -> Lit + Sync,
        roots: impl Iterator<Item = u32>,
    ) -> Logic {
        // Per node of the whole cone, its number here, `NONE` for a node that is not in the logic.
        let mut at = vec![NONE; cone.len()];
        at[0] = 0;
        let mut from = vec![0u32];
        let mut stack: Vec<u32> = roots.collect();
        while let Some(n) = stack.pop() {
            if at[n as usize] != NONE {
                continue;
            }
            at[n as usize] = 0;
            from.push(n);
            stack.push(canon(Lit::new(n, false)).node());
            if cone.is_gate(n) {
                stack.extend(cone.fanins(n).map(Lit::node));
            }
        }
        // The gates over gates of the logic that read nothing else, and stand for themselves or for a node
        // of it: a sum that is proved is not under an open goal, but its carry is.
        let mut above = vec![0u8; cone.len()];
        for n in (1..cone.end()).filter(|&n| mark[n as usize] && cone.is_gate(n)) {
            let to = canon(Lit::new(n, false)).node();
            let of = cone.fanins(n).map(Lit::node);
            let inside = |f: u32| at[f as usize] != NONE;
            let level = of.map(|f| above[f as usize]).into_iter().max().unwrap_or(0) + 1;
            if at[n as usize] == NONE
                && level <= ABOVE
                && of.into_iter().all(inside)
                && of.into_iter().any(|f| cone.is_gate(f))
                && (to == n || at[to as usize] != NONE)
            {
                above[n as usize] = level;
                at[n as usize] = 0;
                from.push(n);
            }
        }
        drop(above);
        from.sort_unstable();
        for (k, &n) in (0..).zip(&from) {
            at[n as usize] = k;
        }
        let lit = |l: Lit| Lit::new(at[l.node() as usize], l.is_compl());
        let to: Vec<Lit> = map_range(from.len(), |k| lit(canon(Lit::new(from[k], false))));
        let count = from.iter().filter(|&&n| cone.leaf_of(n).is_some()).count();
        let mut own = Cone::new(node(count), from.len());
        let mut leaves = vec![NONE; cone.leaves() as usize];
        let mut leaf = 0;
        for &n in &from[1..] {
            let l = if let Some(i) = cone.leaf_of(n) {
                leaves[i as usize] = leaf;
                leaf += 1;
                own.leaf(leaf - 1)
            } else {
                let [a, b] = cone.fanins(n).map(lit);
                if cone.is_xor(n) {
                    own.xor(a, b)
                } else {
                    own.and(a, b)
                }
            };
            // A gate that reads a node outside the logic would be another gate here.
            assert_eq!(l.map(Lit::node), Ok(at[n as usize]), "the logic is closed");
        }
        let split = node(from.partition_point(|&n| n < cone.split()));
        let mut member = vec![[NONE; 2]; from.len()];
        for (n, l) in (0..).zip(&to) {
            let m = &mut member[l.node() as usize][usize::from(n >= split)];
            *m = (*m).min(n);
        }
        Logic {
            leaves,
            cone: own,
            from,
            to,
            split,
            member,
        }
    }

    /// The literal that `l` stands for.
    pub(crate) fn canon(&self, l: Lit) -> Lit {
        self.to[l.node() as usize].flip(l.is_compl())
    }

    fn has(&self, n: u32, side: usize) -> bool {
        !self.cone.is_gate(n) || self.member[n as usize][side] != NONE
    }
}

/// One output of an adder: `out` is the sum or the carry of `of`. Every literal is of a node that
/// is not replaced; the inputs of a sum have no complement, and the first is the constant 0 for
/// two inputs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fact {
    pub(crate) output: Output,
    pub(crate) out: Lit,
    pub(crate) of: [Lit; 3],
    /// The gate whose structure shows it, which stands for the node of `out`.
    pub(crate) gate: u32,
}

/// The key of an adder: the nodes of its inputs, ascending.
type Inputs = [u32; 3];

/// The facts of one side.
#[derive(Default)]
pub(crate) struct Found {
    pub(crate) facts: Vec<Fact>,
    /// Per node, the facts about it.
    pub(crate) sums: BTreeMap<u32, Vec<u32>>,
    pub(crate) carries: BTreeMap<u32, Vec<u32>>,
    /// Per inputs, the facts with them.
    sum_of: BTreeMap<Inputs, Vec<u32>>,
    carry_of: BTreeMap<Inputs, Vec<u32>>,
    /// Per node, a position after those of the inputs of every fact about it.
    pub(crate) rank: Vec<u32>,
}

/// The nodes of the inputs of a fact, ascending.
pub(crate) fn inputs(of: [Lit; 3]) -> Inputs {
    let mut k = of.map(Lit::node);
    k.sort_unstable();
    k
}

impl Found {
    /// The sums with the inputs `k`.
    pub(crate) fn sums_of(&self, k: Inputs) -> &[u32] {
        self.sum_of.get(&k).map_or(&[], Vec::as_slice)
    }

    /// The carries with the inputs `k`.
    pub(crate) fn carries_of(&self, k: Inputs) -> &[u32] {
        self.carry_of.get(&k).map_or(&[], Vec::as_slice)
    }

    /// The tables of `facts` over `nodes` nodes. A fact that would make a node depend on
    /// itself through the facts before it is dropped, so a rewrite by facts ends.
    ///
    /// A carry comes after its sums too, where that makes no cycle: a rewrite from the last node
    /// then meets the carry first and knows which sum belongs to it.
    fn new(facts: Vec<Fact>, nodes: usize) -> Found {
        let mut order = Order::new(&facts, nodes);
        let mut out = Found::default();
        for f in facts {
            let n = f.out.node();
            let of = inputs(f.of);
            // Values that agree by the range of a word: the two top bits of a signed product are
            // equal but for one pair of operands. A sum is not its own carry.
            let mut own = out.sum_of.get(&of).into_iter().flatten();
            if f.output == Output::Carry && own.any(|&s| out.facts[s as usize].out.node() == n) {
                continue;
            }
            let start = usize::from(of[0] == 0);
            if !order.add(n, &of[start..]) {
                continue;
            }
            let k = node(out.facts.len());
            let (by_node, by_inputs) = match f.output {
                Output::Sum => (&mut out.sums, &mut out.sum_of),
                Output::Carry => (&mut out.carries, &mut out.carry_of),
            };
            by_node.entry(n).or_default().push(k);
            by_inputs.entry(of).or_default().push(k);
            if f.output == Output::Carry {
                for &s in out.sum_of.get(&of).into_iter().flatten() {
                    order.add(n, &[out.facts[s as usize].out.node()]);
                }
            }
            out.facts.push(f);
        }
        out.rank = order.ranks();
        out
    }
}

/// An order of nodes in which every node is after those that it depends on, kept while
/// dependencies are added: only the nodes between the two ends of a new one are looked at (Pearce
/// and Kelly, 2006).
struct Order {
    /// Per node, its number here, [`NONE`] for one that no fact names.
    of: Vec<u32>,
    rank: Vec<u32>,
    below: Vec<Vec<u32>>,
    above: Vec<Vec<u32>>,
}

impl Order {
    /// The nodes of `facts`, in their own order, with no dependency.
    fn new(facts: &[Fact], nodes: usize) -> Order {
        let mut of = vec![NONE; nodes];
        for l in facts.iter().flat_map(|f| f.of.into_iter().chain([f.out])) {
            of[l.node() as usize] = 0;
        }
        let mut n = 0;
        for k in of.iter_mut().filter(|k| **k == 0) {
            *k = n;
            n += 1;
        }
        Order {
            of,
            rank: (0..n).collect(),
            below: vec![Vec::new(); n as usize],
            above: vec![Vec::new(); n as usize],
        }
    }

    /// The position of each node, 0 for one without.
    fn ranks(&self) -> Vec<u32> {
        let rank = |&k: &u32| self.rank.get(k as usize).map_or(0, |r| r + 1);
        self.of.iter().map(rank).collect()
    }

    /// Makes node `n` depend on each of `on`, unless one of them depends on `n`.
    fn add(&mut self, n: u32, on: &[u32]) -> bool {
        let n = self.of[n as usize];
        let on = on.iter().map(|&m| self.of[m as usize]).collect::<Vec<_>>();
        for &m in &on {
            if m == n || (self.rank[m as usize] > self.rank[n as usize] && !self.move_after(n, m)) {
                return false;
            }
        }
        for &m in &on {
            self.below[n as usize].push(m);
            self.above[m as usize].push(n);
        }
        true
    }

    /// Moves node `n` and what depends on it after node `m` and what `m` depends on, unless `m`
    /// depends on `n`.
    fn move_after(&mut self, n: u32, m: u32) -> bool {
        let (low, high) = (self.rank[n as usize], self.rank[m as usize]);
        let reach = |from: u32, to: &[Vec<u32>], inside: &dyn Fn(u32) -> bool| {
            let mut seen = BTreeMap::from([(self.rank[from as usize], from)]);
            let mut stack = vec![from];
            while let Some(k) = stack.pop() {
                for &k in &to[k as usize] {
                    let r = self.rank[k as usize];
                    if inside(r) && seen.insert(r, k).is_none() {
                        stack.push(k);
                    }
                }
            }
            seen
        };
        let up = reach(n, &self.above, &|r| r <= high);
        if up.contains_key(&high) {
            return false;
        }
        let down = reach(m, &self.below, &|r| r >= low);
        let mut free: Vec<u32> = up.keys().chain(down.keys()).copied().collect();
        free.sort_unstable();
        for (r, &k) in free.into_iter().zip(down.values().chain(up.values())) {
            self.rank[k as usize] = r;
        }
        true
    }
}

/// The nodes of one side that have the values of the majority of `k` with one or none of the three
/// complemented, whose digests are `majority`.
fn carries(
    logic: &Logic,
    side: usize,
    k: Inputs,
    majority: &[Digest; 4],
    (values, by_value): (&[Digest], &[(u64, u32)]),
) -> Vec<Fact> {
    let mut out = Vec::new();
    for (inv, &(d, flip)) in majority.iter().enumerate() {
        let from = by_value.partition_point(|e| e.0 < d);
        let same = by_value[from..].iter().take_while(|e| e.0 == d);
        let own = same.filter(|e| logic.has(e.1, side) && !k.contains(&e.1));
        for &(d, g) in own.take(SAME) {
            if d != values[0].0 {
                out.push(Fact {
                    output: Output::Carry,
                    out: Lit::new(g, flip != values[g as usize].1),
                    of: std::array::from_fn(|i| Lit::new(k[i], i == inv)),
                    gate: logic.member[g as usize][side],
                });
            }
        }
    }
    out
}

/// The adders of the two sides.
pub(crate) struct Adders<'a> {
    pub(crate) logic: &'a Logic,
    pub(crate) sides: [Found; 2],
    /// Per node, the number of its values on the patterns, up to complement, and whether it is the
    /// complement of the first node with them.
    class: Vec<(u32, bool)>,
    /// Per class, the nodes that are not replaced.
    members: BTreeMap<u32, Vec<u32>>,
}

/// The bits of a word from the lowest, as the literals of the two sides.
pub(crate) type Bits = Vec<[Lit; 2]>;

/// A chain of sums as a word, and the words that end at a carry inside it.
///
/// A sum bit that is merged says nothing about the carry into it, where the two sides add other
/// rows. A carry `c` out of bit `i` is the top bit of a word of its own, the bits up to `i` and `c`.
pub(crate) struct Chain {
    pub(crate) bits: Bits,
    pub(crate) inner: Vec<Bits>,
}

impl<'a> Adders<'a> {
    /// The adders of `logic`. `same` is equal for nodes that have the same values on all patterns
    /// of the caller, up to complement: a finer answer than the patterns here give alone.
    pub(crate) fn new(
        logic: &'a Logic,
        patterns: (u64, &[Word]),
        same: &dyn Fn(u32) -> u64,
    ) -> Result<Adders<'a>, ProveError> {
        let n = logic.cone.len();
        let cuts = cuts(logic);
        // The sums, by gate: the gate as the XOR of nodes that are not replaced.
        let sums: Vec<Vec<Fact>> = map_range(n, |g| sums(logic, node(g), &cuts[g]));
        drop(cuts);
        let mut facts: [Vec<Fact>; 2] = Default::default();
        for f in sums.into_iter().flatten() {
            facts[usize::from(f.gate >= logic.split)].push(f);
        }
        let side_keys = [0, 1].map(|side| {
            let mut k: Vec<Inputs> = facts[side].iter().map(|f: &Fact| inputs(f.of)).collect();
            sort_by_key(&mut k, |k| *k);
            k.dedup();
            k
        });
        let mut keys = side_keys.concat();
        sort_by_key(&mut keys, |k| *k);
        keys.dedup();
        // The place of each key of a side in the list of both.
        let at = side_keys.each_ref().map(|k| {
            let place = |i: usize| keys.partition_point(|e| *e < k[i]);
            map_range(k.len(), place)
        });
        let (values, majority) = values(logic, patterns, &keys)?;
        // The gates that are not replaced, by value.
        let mut by_value: Vec<(u64, u32)> = (1..node(n))
            .filter(|&g| logic.cone.is_gate(g) && logic.to[g as usize].node() == g)
            .map(|g| (values[g as usize].0, g))
            .collect();
        sort_by_key(&mut by_value, |e| *e);
        for (side, keys) in side_keys.iter().enumerate() {
            let found = map_range(keys.len(), |i| {
                carries(
                    logic,
                    side,
                    keys[i],
                    &majority[at[side][i]],
                    (&values, &by_value),
                )
            });
            facts[side].extend(found.into_iter().flatten());
        }
        let [a, b] = facts;
        let sides = [Found::new(a, n), Found::new(b, n)];
        // The classes of the caller split those of the patterns here.
        let mut ids: BTreeMap<(u64, u64), u32> = BTreeMap::new();
        let class: Vec<(u32, bool)> = (0..node(n))
            .map(|g| {
                let (a, (b, flip)) = (same(g), values[g as usize]);
                let next = node(ids.len());
                (*ids.entry((a, b)).or_insert(next), flip)
            })
            .collect();
        let mut members: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for g in (1..node(n)).filter(|&g| logic.to[g as usize].node() == g) {
            members.entry(class[g as usize].0).or_default().push(g);
        }
        Ok(Adders {
            logic,
            sides,
            class,
            members,
        })
    }

    /// The words of the first side: chains of sums, the longest first. A bit is in one word only.
    ///
    /// Each bit comes with a literal of the second side that has its values. The complements of the
    /// bits are such that a carry goes from bit to bit with one sign. Words whose bits are all
    /// merged are left out, but for those with an open carry inside, which `carries` asks for.
    pub(crate) fn words(&self, carries: bool) -> Vec<Chain> {
        let first = &self.sides[0];
        let partners = |n: u32| {
            let all = self.members.get(&self.class[n as usize].0).into_iter();
            all.flatten().copied().filter(|&m| self.logic.has(m, 1))
        };
        // The sums that read each class of values.
        let mut reads: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut order: Vec<u32> = Vec::new();
        for (&n, facts) in &first.sums {
            if partners(n).next().is_none() {
                continue;
            }
            order.push(n);
            for l in facts.iter().flat_map(|&f| first.facts[f as usize].of) {
                if l.node() != 0 {
                    reads
                        .entry(self.class[l.node() as usize].0)
                        .or_default()
                        .push(n);
                }
            }
        }
        // From a sum, the sums that read its carry, with the carry.
        let mut next: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
        for &n in &order {
            let mut to: BTreeMap<u32, u32> = BTreeMap::new();
            for &f in &first.sums[&n] {
                for &c in first.carries_of(inputs(first.facts[f as usize].of)) {
                    let carry = first.facts[c as usize].out.node();
                    for &m in reads
                        .get(&self.class[carry as usize].0)
                        .into_iter()
                        .flatten()
                    {
                        if first.rank[m as usize] > first.rank[n as usize] {
                            to.entry(m).or_insert(c);
                        }
                    }
                }
            }
            next.insert(n, to.into_iter().collect());
        }
        // The sums that are linked to no open bit are in no word. A large design has many, and
        // their chains must not take the places of the words.
        let mut group: BTreeMap<u32, u32> = order.iter().map(|&n| (n, n)).collect();
        for (&n, to) in &next {
            for &(m, _) in to {
                let (a, b) = (end(&mut group, n), end(&mut group, m));
                group.insert(a.max(b), a.min(b));
            }
        }
        // The carry out of the last sum is a bit of the word too, and `carries` asks for the others.
        let is_open = |n: u32| {
            let own = first.sums[&n].iter().flat_map(|&f| {
                let of = inputs(first.facts[f as usize].of);
                first.carries_of(of).iter()
            });
            let mut own = own.map(|&c| first.facts[c as usize].out.node());
            let open = |c: u32| partners(c).any(|m| m != c);
            !self.logic.has(n, 1) || (carries || next[&n].is_empty()) && own.any(open)
        };
        let open = order.iter().filter(|&&n| is_open(n));
        let open: Vec<u32> = open.copied().collect();
        let open: BTreeSet<u32> = open.into_iter().map(|n| end(&mut group, n)).collect();
        order.retain(|&n| open.contains(&end(&mut group, n)));
        // The last sum first, so what follows a sum is known.
        order.sort_by_key(|&n| std::cmp::Reverse(first.rank[n as usize]));
        let mut used = vec![false; self.logic.cone.len()];
        // Per sum, the length of the longest chain from it, the next sum and the carry between.
        let mut best: Vec<(usize, Option<(u32, u32)>)> = vec![(0, None); used.len()];
        let mut out = Vec::new();
        for _ in 0..MAX_WORDS {
            let mut top = (0, 0);
            for &n in order.iter().filter(|&&n| !used[n as usize]) {
                let mut b = (1, None);
                for &(m, c) in &next[&n] {
                    let l = best[m as usize].0 + 1;
                    if !used[m as usize] && l > b.0 {
                        b = (l, Some((m, c)));
                    }
                }
                if b.0 > top.0 {
                    top = (b.0, n);
                }
                best[n as usize] = b;
            }
            if top.0 < MIN_BITS {
                break;
            }
            let (mut chain, mut n) = (Vec::new(), top.1);
            loop {
                used[n as usize] = true;
                let link = best[n as usize].1;
                chain.push((n, link.map(|l| l.1)));
                match link {
                    Some((m, _)) if chain.len() < MAX_BITS - 1 => n = m,
                    _ => break,
                }
            }
            let (bits, open) = self.bits(&chain, partners);
            // A carry inside the chain that is not merged is the top bit of the word below it.
            let open = open.into_iter().filter(|_| carries);
            let open = open.filter(|(i, _)| (MIN_BITS..=bits.len() + 1).contains(&(i + 1)));
            let inner = open.map(|(i, c)| [&bits[..i], &[c]].concat()).collect();
            out.push(Chain { bits, inner });
        }
        out.retain(|c: &Chain| !c.inner.is_empty() || c.bits.iter().any(|[x, y]| x != y));
        out
    }

    /// Whether two nodes have the same values.
    fn alike(&self, a: u32, b: u32) -> bool {
        self.class[a as usize].0 == self.class[b as usize].0
    }

    /// The word of a chain: per sum, the carry that goes to the next.
    fn bits<I: DoubleEndedIterator<Item = u32>>(
        &self,
        chain: &[(u32, Option<u32>)],
        partners: impl Fn(u32) -> I,
    ) -> (Bits, Vec<(usize, [Lit; 2])>) {
        let first = &self.sides[0];
        let mut out: Vec<Lit> = Vec::new();
        // The carry into the bit, with its sign.
        let mut carry: Option<Lit> = None;
        let mut carries = Vec::new();
        for (i, &(n, link)) in chain.iter().enumerate() {
            // The last bit has a carry out when it reads the carry in.
            let link = link.or_else(|| {
                let c = carry?;
                let own = first.sums[&n]
                    .iter()
                    .map(|&f| inputs(first.facts[f as usize].of));
                let own = own.filter(|k| k.iter().any(|&m| self.alike(m, c.node())));
                own.flat_map(|k| first.carries_of(k))
                    .copied()
                    .filter(|&f| {
                        partners(first.facts[f as usize].out.node())
                            .next()
                            .is_some()
                    })
                    .max_by_key(|&f| first.facts[f as usize].out.node())
            });
            let mut compl = false;
            let mut out_carry = None;
            if let Some(f) = link.map(|f| &first.facts[f as usize]) {
                // The majority of three complements is the complement of the majority: the sign of
                // the carry in decides which of the two forms is meant.
                let sign = |l: Lit| l.is_compl() ^ self.class[l.node() as usize].1;
                let flip = carry.is_some_and(|c| {
                    let at = f.of.iter().find(|l| self.alike(l.node(), c.node()));
                    at.is_some_and(|&l| sign(l) != sign(c))
                });
                let odd = f.of.iter().filter(|l| l.is_compl() != flip).count() % 2 == 1;
                let sum = first
                    .sums_of(inputs(f.of))
                    .iter()
                    .map(|&s| first.facts[s as usize].out);
                compl = sum.filter(|l| l.node() == n).any(Lit::is_compl) ^ odd;
                out_carry = Some(f.out.flip(flip));
            }
            out.push(Lit::new(n, compl));
            if i + 1 == chain.len() {
                out.extend(out_carry);
            } else if let Some(c) = out_carry {
                // Every gate of the second side with its values: one that is merged later does not
                // help the others.
                let others = partners(c.node()).filter(|&m| m >= self.logic.split);
                for m in others.take(SAME) {
                    let flip = self.class[m as usize].1 != self.class[c.node() as usize].1;
                    carries.push((i + 1, [c, Lit::new(m, c.is_compl() ^ flip)]));
                }
            }
            carry = out_carry;
        }
        // Bits next to each other with the same values (copies of a sign, or the two top bits of a
        // signed product) take different partners, in order: the sums, then the other gates, one
        // of which can be the carry out.
        let sum = |m: &u32| self.sides[1].sums.contains_key(m);
        let mut bits = Bits::new();
        for run in out.chunk_by(|a, b| self.alike(a.node(), b.node())) {
            let (sums, others): (Vec<u32>, Vec<u32>) = partners(run[0].node()).partition(sum);
            let ends = |v: &[u32], n: usize| v[v.len().saturating_sub(n)..].to_vec();
            let mut of = ends(&sums, run.len());
            of.extend(ends(&others, run.len() - of.len()));
            for (i, &x) in run.iter().enumerate() {
                let Some(&m) = of.get(i).or(of.last()) else {
                    return (bits, carries);
                };
                let flip = self.class[m as usize].1 != self.class[x.node() as usize].1;
                bits.push([x, Lit::new(m, x.is_compl() ^ flip)]);
            }
        }
        (bits, carries)
    }
}

/// The lowest node of the group of `n`. The way to it is made shorter.
fn end(group: &mut BTreeMap<u32, u32>, mut n: u32) -> u32 {
    loop {
        let up = group[&n];
        if up == n {
            return n;
        }
        let next = group[&up];
        group.insert(n, next);
        n = next;
    }
}

/// A position as a node number.
fn node(k: usize) -> u32 {
    u32::try_from(k).unwrap_or(NONE)
}

/// A cut of a node: at most three nodes that are not replaced, ascending, and the truth table of
/// the node over them, with the first `k` of the three as the variables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cut {
    of: Inputs,
    k: u8,
    table: u8,
}

/// The truth tables of the three variables of a cut, and of the two parities.
const VARS: [u8; 3] = [0xaa, 0xcc, 0xf0];
const XOR3: u8 = 0xaa ^ 0xcc ^ 0xf0;
const XOR2: u8 = 0xaa ^ 0xcc;

impl Cut {
    fn leaves(&self) -> &[u32] {
        &self.of[..self.k as usize]
    }

    /// The function over the leaves `of`, which hold those of the cut.
    fn over(&self, of: &[u32]) -> u8 {
        let mut out = 0;
        for row in 0..8 {
            let mut at = 0;
            for (i, l) in self.leaves().iter().enumerate() {
                let p = of.iter().position(|m| m == l).unwrap_or(0);
                at |= (row >> p & 1) << i;
            }
            out |= (self.table >> at & 1) << row;
        }
        out
    }

    fn parity(&self) -> bool {
        let t = self.table.min(!self.table);
        (self.k == 3 && t == XOR3.min(!XOR3)) || (self.k == 2 && t == XOR2.min(!XOR2))
    }
}

/// The cuts of every node, over nodes that are not replaced. A node that is replaced has its own
/// cuts and those of the node that stands for it, when that is of the same side: the adders of a
/// side are those that it is made of. In parallel over the nodes of a level; memory:
/// [`CUTS`] cuts of 16 bytes a node.
fn cuts(logic: &Logic) -> Vec<Vec<Cut>> {
    let n = logic.cone.len();
    let mut level = vec![0usize; n];
    let mut levels: Vec<Vec<u32>> = Vec::new();
    for g in 0..node(n) {
        let to = logic.to[g as usize].node();
        let mut l = if to == g { 0 } else { level[to as usize] + 1 };
        if logic.cone.is_gate(g) {
            for f in logic.cone.fanins(g) {
                l = l.max(level[f.node() as usize] + 1);
            }
        }
        level[g as usize] = l;
        if l >= levels.len() {
            levels.resize(l + 1, Vec::new());
        }
        levels[l].push(g);
    }
    let mut out: Vec<Vec<Cut>> = vec![Vec::new(); n];
    for nodes in levels {
        let one = |i: usize| node_cuts(logic, &out, nodes[i]);
        let made: Vec<Vec<Cut>> = if nodes.len() < INLINE {
            (0..nodes.len()).map(one).collect()
        } else {
            map_range(nodes.len(), one)
        };
        for (&g, c) in nodes.iter().zip(made) {
            out[g as usize] = c;
        }
    }
    out
}

/// The cuts of node `g` from those of its fanins: the parities first, then the smallest, and last
/// the node itself.
fn node_cuts(logic: &Logic, done: &[Vec<Cut>], g: u32) -> Vec<Cut> {
    let to = logic.to[g as usize];
    let flip = |t: u8, c: bool| if c { !t } else { t };
    // A gate that is constant by the range of a word keeps its logic too: without it the last stage of a
    // sum is the stage before it, which is none.
    let mut cuts: Vec<Cut> = Vec::new();
    if logic.cone.is_gate(g) {
        let [a, b] = logic.cone.fanins(g);
        let xor = logic.cone.is_xor(g);
        for x in &done[a.node() as usize] {
            for y in &done[b.node() as usize] {
                let mut of = [0; 3];
                let mut k = 0;
                let mut fits = true;
                for &l in x.leaves().iter().chain(y.leaves()) {
                    if !of[..k].contains(&l) {
                        if k == 3 {
                            fits = false;
                            break;
                        }
                        of[k] = l;
                        k += 1;
                    }
                }
                of[..k].sort_unstable();
                if !fits {
                    continue;
                }
                let p = flip(x.over(&of[..k]), a.is_compl());
                let q = flip(y.over(&of[..k]), b.is_compl());
                let table = if xor { p ^ q } else { p & q };
                // With a fanin that is constant the same nodes can give two functions.
                if cuts
                    .iter()
                    .any(|c| c.leaves() == &of[..k] && c.table == table)
                {
                    continue;
                }
                cuts.push(Cut {
                    of,
                    k: u8::try_from(k).unwrap_or(3),
                    table,
                });
            }
        }
    }
    let own = Cut {
        of: [to.node(), 0, 0],
        k: u8::from(to.node() != 0),
        table: flip(if to.node() == 0 { 0 } else { VARS[0] }, to.is_compl()),
    };
    if to.node() != g && (to.node() < logic.split) == (g < logic.split) {
        for c in &done[to.node() as usize] {
            if c.leaves() != own.leaves() && !cuts.iter().any(|o| o.leaves() == c.leaves()) {
                cuts.push(Cut {
                    table: flip(c.table, to.is_compl()),
                    ..*c
                });
            }
        }
    }
    cuts.retain(|c| c.leaves() != own.leaves());
    cuts.sort_by_key(|c| (!c.parity(), c.k));
    cuts.truncate(CUTS - 1);
    cuts.push(own);
    cuts
}

/// Gate `g` as a sum: the cuts of three nodes first, then those of two.
fn sums(logic: &Logic, g: u32, cuts: &[Cut]) -> Vec<Fact> {
    let to = logic.to[g as usize];
    if !logic.cone.is_gate(g) || to.node() == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for k in [3, 2] {
        for c in cuts.iter().filter(|c| c.k == k && c.parity()) {
            let [x, y, z] = c.of;
            let of = if k == 3 { [x, y, z] } else { [0, x, y] };
            let compl = c.table != if k == 3 { XOR3 } else { XOR2 };
            out.push(Fact {
                output: Output::Sum,
                out: Lit::new(to.node(), compl ^ to.is_compl()),
                of: of.map(|n| Lit::new(n, false)),
                gate: g,
            });
        }
    }
    out
}

/// A digest of values up to complement, and whether they were complemented for it.
type Digest = (u64, bool);

/// The digests of every node, and per `keys` those of the majority of the three nodes, with the
/// first, second, third or none of them complemented. In parallel over both; memory: 16 bytes for
/// each digest and the values of [`BATCH`] words.
fn values(
    logic: &Logic,
    (seed, shown): (u64, &[Word]),
    keys: &[Inputs],
) -> Result<(Vec<Digest>, Vec<[Digest; 4]>), ProveError> {
    let n = logic.cone.len();
    let sim = Sim::new(&logic.cone)?;
    let leaves = logic.cone.leaves();
    let mut nodes: Vec<Digest> = vec![(0, false); n];
    let mut majority: Vec<[Digest; 4]> = vec![[(0, false); 4]; keys.len()];
    let fold = |d: Digest, first: bool, row: &mut dyn Iterator<Item = u64>| {
        let mut d = d;
        for (i, w) in row.enumerate() {
            if first && i == 0 {
                d.1 = w & 1 == 1;
            }
            let w = if d.1 { !w } else { w };
            d.0 = sc_sim::mix(d.0 ^ w).wrapping_add(sc_sim::GOLDEN);
        }
        d
    };
    let shown = shown.chunks(BATCH as usize).map(Some);
    let random = (0..WORDS / BATCH).map(|_| None);
    for (at, fixed) in (0u32..).zip(random.chain(shown)) {
        let row = |k: u64| {
            let s = sc_sim::mix(seed ^ (u64::from(at) << 32) ^ k);
            keyed(s, (0..leaves).map(u64::from), BATCH)
        };
        // Half of the words are uniform, a quarter are mostly 0 and a quarter mostly 1, by turns
        // one bit in 4 and in 8: a carry over many bits is hardly ever 1 on uniform patterns, and
        // the two top bits of a signed product differ for one pair of operands only, both with a
        // single 1.
        let (mut pats, more, most) = (row(1), row(2), row(3));
        for i in 0..leaves {
            for (w, one) in [(2, true), (3, false)] {
                let mut few = more.row(i)[w];
                if at % 2 == 1 {
                    few &= most.row(i)[w];
                }
                let x = &mut pats.row_mut(i)[w];
                *x = if one { *x & few } else { !(*x & few) };
            }
        }
        for (w, word) in fixed.into_iter().flatten().enumerate() {
            for &(i, x) in word {
                let i = logic.leaves[i as usize];
                if i != NONE {
                    pats.row_mut(i)[w] = x;
                }
            }
        }
        let v = sim.run(&pats)?;
        nodes = map_range(n, |g| {
            fold(nodes[g], at == 0, &mut v.node(node(g)).iter().copied())
        });
        majority = map_range(keys.len(), |k| {
            let [x, y, z] = keys[k].map(|g| v.node(g));
            std::array::from_fn(|inv| {
                let not = |i: usize| if i == inv { u64::MAX } else { 0 };
                let mut row = (0..BATCH as usize).map(|w| {
                    let (x, y, z) = (x[w] ^ not(0), y[w] ^ not(1), z[w] ^ not(2));
                    (x & y) | (x & z) | (y & z)
                });
                fold(majority[k][inv], at == 0, &mut row)
            })
        });
    }
    Ok((nodes, majority))
}
