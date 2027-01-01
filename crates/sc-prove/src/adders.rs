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
use crate::patterns::{Patterns, keyed};
use crate::shared::{Carries, Word};
use crate::sim::Sim;
use crate::word::Output;

/// The words of patterns that the values of a node are taken from, and those run at once.
pub(crate) const WORDS: u32 = 64;
pub(crate) const BATCH: u32 = 4;

/// The cuts of a node that its readers see at most.
const CUTS: usize = 16;

/// The nodes of one side with the values of one majority that are taken as its carry at most.
const SAME: usize = 8;

/// The sums of two that a node is looked up in at most, for a sum of three that it hides.
const TWICE: usize = 8;

/// The adders in a row through which a sign that is in all of them is followed.
const HIDDEN_ROUNDS: usize = 3;

/// The gates between the logic of the open goals and a gate over it that is searched too, at most.
const ABOVE: u8 = 6;

/// The chains of one group of sums that are linked, and those of a round for a small logic.
const MAX_WORDS: usize = 64;

/// The nodes of the logic for each chain of a round. The logic of a product or a sum with a word of its own
/// has more, so a design with many equal units has a place for each.
const WORD_NODES: usize = 1 << 10;

/// The bits of the shortest and of the longest chain.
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
    /// See [`Adders::with`].
    strict: bool,
}

/// The bits of a word from the lowest, as the literals of the two sides.
pub(crate) type Bits = Vec<[Lit; 2]>;

/// The sums of a chain from the lowest, each with the carry that goes to the next.
pub(crate) type Sums = Vec<(u32, Option<u32>)>;

/// Per sum of the first side, the sums that read its carry, with the carry.
type Links = BTreeMap<u32, Vec<(u32, u32)>>;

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
        Adders::with(logic, patterns, same, false)
    }

    /// [`Adders::new`] with `strict` for words whose rows have a common sign:
    ///
    /// - a carry that is a sum, or has the values of one of its inputs, is believed after all others. By
    ///   the range of a word its last sums agree, and then a sign or another sum looks like a carry and can
    ///   be taken for the real one. It can also be the only one there is, so this is not always better;
    /// - the sums that such a sign hides are facts too ([`twice`]);
    /// - each open top bit has a chain of its own ([`Adders::below_open`]).
    pub(crate) fn with(
        logic: &'a Logic,
        patterns: (u64, &[Word]),
        same: &dyn Fn(u32) -> u64,
        strict: bool,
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
        let hidden = facts
            .each_ref()
            .map(|of| if strict { twice(of) } else { Vec::new() });
        let side_keys = [0, 1].map(|side| {
            let all = facts[side].iter().chain(&hidden[side]);
            let mut k: Vec<Inputs> = all.map(|f: &Fact| inputs(f.of)).collect();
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
            // A fact that would make a node depend on itself through those before it is dropped, so the
            // order says which ones are believed. What the cuts show comes first, then the hidden sums that
            // have a carry too.
            let place = |f: &Fact| keys.partition_point(|k| *k < inputs(f.of));
            let mut is_shown = vec![false; keys.len()];
            let mut is_sum = vec![false; n];
            for f in &facts[side] {
                is_shown[place(f)] = true;
                is_sum[f.out.node() as usize] = true;
            }
            let of = |rank: usize| {
                let found = found.iter().zip(&is_shown);
                let all = found.flat_map(|(f, s)| f.iter().map(move |f| (f, s)));
                let own = all.filter(|(f, s)| {
                    let value = |l: Lit| values[l.node() as usize].0;
                    let is_input = f.of.iter().any(|l| value(*l) == value(f.out));
                    let by_range = is_input || is_sum[f.out.node() as usize];
                    rank == if strict && by_range {
                        2
                    } else {
                        usize::from(!**s)
                    }
                });
                own.map(|e| *e.0).collect::<Vec<_>>()
            };
            let [one, two, three] = [of(0), of(1), of(2)];
            facts[side].extend(one);
            facts[side].extend(hidden[side].iter().filter(|f| !found[place(f)].is_empty()));
            facts[side].extend(two.into_iter().chain(three));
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
            strict,
        })
    }

    /// The words of the first side: chains of sums, the longest first. A bit is in one word only.
    ///
    /// Each bit comes with a literal of the second side that has its values. The complements of the
    /// bits are such that a carry goes from bit to bit with one sign. Words whose bits are all
    /// merged are left out, but for those with an open carry inside with [`Carries::All`].
    pub(crate) fn words(&self, carries: Carries) -> Vec<Chain> {
        let is_all = carries == Carries::All;
        let first = &self.sides[0];
        let partners = |n: u32| {
            let all = self.members.get(&self.class[n as usize].0).into_iter();
            all.flatten().copied().filter(|&m| self.logic.has(m, 1))
        };
        let has_partner = |n: &u32| partners(*n).next().is_some();
        let mut order: Vec<u32> = first.sums.keys().copied().filter(has_partner).collect();
        let next = self.links(&order);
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
            !self.logic.has(n, 1) || (is_all || next[&n].is_empty()) && own.any(open)
        };
        let open = order.iter().filter(|&&n| is_open(n));
        let open: Vec<u32> = open.copied().collect();
        let open: BTreeSet<u32> = open.into_iter().map(|n| end(&mut group, n)).collect();
        order.retain(|&n| open.contains(&end(&mut group, n)));
        // The last sum first, so what follows a sum is known.
        order.sort_by_key(|&n| std::cmp::Reverse(first.rank[n as usize]));
        // Sums that no carry links are in no word together, so each group is searched by itself: a design
        // with many equal units has as many groups.
        let mut groups: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &n in &order {
            groups.entry(end(&mut group, n)).or_default().push(n);
        }
        let groups: Vec<Vec<u32>> = groups.into_values().collect();
        let chains = map_range(groups.len(), |i| longest(&groups[i], &next));
        let mut chains: Vec<Sums> = chains.into_iter().flatten().collect();
        // The longest first, and of two of one length the one with the later start.
        let rank = |c: &Sums| std::cmp::Reverse((c.len(), first.rank[c[0].0 as usize]));
        chains.sort_by_key(rank);
        chains.truncate(self.most());
        if self.strict {
            self.below_open(&next, &mut chains);
        }
        let mut out = Vec::new();
        for chain in chains {
            let (bits, open) = self.bits(&chain, partners);
            // A carry inside the chain that is not merged is the top bit of the word below it.
            let open = open.into_iter().filter(|_| carries != Carries::None);
            let open = open.filter(|(i, _)| (MIN_BITS..=bits.len() + 1).contains(&(i + 1)));
            let inner = open.map(|(i, c)| [&bits[..i], &[c]].concat()).collect();
            out.push(Chain { bits, inner });
        }
        out.retain(|c: &Chain| is_all && !c.inner.is_empty() || c.bits.iter().any(|[x, y]| x != y));
        out
    }

    /// The words of a round at most.
    fn most(&self) -> usize {
        MAX_WORDS.max(self.logic.cone.len() / WORD_NODES)
    }

    /// For each of the sums `of` of the first side, those of them that read its carry, with the carry.
    fn links(&self, of: &[u32]) -> Links {
        let first = &self.sides[0];
        // The sums that read each class of values.
        let mut reads: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &n in of {
            for l in first.sums[&n]
                .iter()
                .flat_map(|&f| first.facts[f as usize].of)
            {
                if l.node() != 0 {
                    let class = self.class[l.node() as usize].0;
                    reads.entry(class).or_default().push(n);
                }
            }
        }
        let mut next = Links::new();
        for &n in of {
            let mut to: BTreeMap<u32, u32> = BTreeMap::new();
            for &f in &first.sums[&n] {
                for &c in first.carries_of(inputs(first.facts[f as usize].of)) {
                    let carry = first.facts[c as usize].out.node();
                    let of = reads.get(&self.class[carry as usize].0);
                    for &m in of.into_iter().flatten() {
                        if first.rank[m as usize] > first.rank[n as usize] {
                            to.entry(m).or_insert(c);
                        }
                    }
                }
            }
            next.insert(n, to.into_iter().collect());
        }
        next
    }

    /// Whether each adder of the sum `m` of the first side has the carry `c` itself, and not only another node
    /// with its values.
    fn is_own(&self, m: u32, c: u32) -> bool {
        let fact = |k: u32| &self.sides[0].facts[k as usize];
        let carry = fact(c).out.node();
        let mut sums = self.sides[0].sums[&m].iter();
        sums.all(|&f| inputs(fact(f).of).contains(&carry))
    }

    /// Adds a chain for each open sum that is in a chain with other bits below it than its own.
    ///
    /// Sums of several words can read one carry: the last columns of words with a common sign do. The
    /// longest chain then takes the top bits of the others.
    fn below_open(&self, next: &Links, chains: &mut Vec<Sums>) {
        let mut before: BTreeMap<u32, u32> = BTreeMap::new();
        for c in &*chains {
            before.extend(c.windows(2).map(|w| (w[1].0, w[0].0)));
        }
        let is_known = |c: &Sums| c.windows(2).all(|w| before.get(&w[1].0) == Some(&w[0].0));
        let new = self.down(next, |n| !self.logic.has(n, 1));
        let new = new.into_iter().filter(|c| !is_known(c));
        let left = self.most() - chains.len();
        chains.extend(new.take(left));
    }

    /// The chains that end at the sums for which `is_top` holds, but at none that is in a chain
    /// already. Each is found from its last sum down: before each sum the one that ends the longest
    /// chain.
    fn down(&self, next: &Links, is_top: impl Fn(u32) -> bool) -> Vec<Sums> {
        let mut order: Vec<u32> = next.keys().copied().collect();
        order.sort_by_key(|&n| self.sides[0].rank[n as usize]);
        // A carry that is one of its own inputs is the sign of a row, which every column reads.
        let is_input = |c: u32| {
            let f = &self.sides[0].facts[c as usize];
            f.of.iter().any(|l| self.alike(l.node(), f.out.node()))
        };
        // Per sum, the length of the longest chain that ends there, and the sum before with its carry.
        let longest = |is_link: &dyn Fn(u32, u32) -> bool| {
            let mut best: BTreeMap<u32, (usize, Option<(u32, u32)>)> = BTreeMap::new();
            for &n in &order {
                let own = best.entry(n).or_insert((1, None)).0;
                for &(m, c) in next[&n].iter().filter(|e| is_link(e.0, e.1)) {
                    let e = best.entry(m).or_insert((1, None));
                    // Of two sums of a column the last one is the bit, and the other a row of it.
                    if own + 1 >= e.0 {
                        *e = (own + 1, Some((n, c)));
                    }
                }
            }
            best
        };
        // Carries of several words can agree in the last columns, and by the range of a word its own ones
        // too. So those with equal values are taken where no others lead to a sum.
        let best = [
            longest(&|m, c| !is_input(c) && self.is_own(m, c)),
            longest(&|_, c| !is_input(c)),
            longest(&|_, _| true),
        ];
        let mut done: BTreeSet<u32> = BTreeSet::new();
        let mut out = Vec::new();
        for &n in order.iter().rev().filter(|&&n| is_top(n)) {
            if out.len() == self.most() {
                break;
            }
            let of = (0..best.len()).find(|&k| best[k][&n].0 >= MIN_BITS);
            let Some(k) = of.filter(|_| !done.contains(&n)) else {
                continue;
            };
            let (mut chain, mut at) = (vec![(n, None)], n);
            // The first carry of a word can be a gate of one of its inputs, so the last link is by values.
            while let Some((m, c)) =
                { best[k][&at].1.or(best[k.max(1)][&at].1) }.filter(|_| chain.len() < MAX_BITS - 1)
            {
                chain.push((m, Some(c)));
                at = m;
            }
            // A chain by equal values can go through the top bits of other words, which have their own.
            if k == 0 {
                done.extend(chain.iter().map(|l| l.0));
            }
            chain.reverse();
            out.push(chain);
        }
        out
    }

    /// The words whose low bits have no gate in the second side: each as a chain, with the number of the
    /// low bits up to the last one without a gate.
    pub(crate) fn without_low_bits(&self) -> Vec<(Sums, usize)> {
        let has_partner = |n: u32| {
            let all = self.members.get(&self.class[n as usize].0).into_iter();
            all.flatten().any(|&m| self.logic.has(m, 1))
        };
        let all: Vec<u32> = self.sides[0].sums.keys().copied().collect();
        let chains = self.down(&self.links(&all), has_partner);
        let low = |c: &Sums| c.iter().rposition(|l| !has_partner(l.0)).map(|i| i + 1);
        let found = chains.into_iter().filter_map(|c| low(&c).map(|n| (c, n)));
        found.collect()
    }

    /// The bits of the chain of sums `chain` of the first side, each with the sign with which a carry goes
    /// from bit to bit.
    pub(crate) fn signed(&self, chain: &[(u32, Option<u32>)]) -> Vec<Lit> {
        let (mut bits, _) = self.bits(chain, std::iter::once);
        bits.truncate(chain.len());
        bits.into_iter().map(|[x, _]| x).collect()
    }

    /// A literal by its values: its class, and whether it is the complement of the first of the class.
    pub(crate) fn value(&self, l: Lit) -> (u32, bool) {
        let (class, flip) = self.class[l.node() as usize];
        (class, flip != l.is_compl())
    }

    /// The literals of the whole cone with the values `of`, of the second side where it has one.
    pub(crate) fn literals(&self, of: &[(u32, bool)]) -> Option<Vec<Lit>> {
        let one = |&(class, compl): &(u32, bool)| {
            if self.class[0].0 == class {
                return Some(Lit::FALSE.flip(compl != self.class[0].1));
            }
            let &n = self.members.get(&class)?.last()?;
            let flip = self.class[n as usize].1 != compl;
            Some(Lit::new(self.logic.from[n as usize], flip))
        };
        of.iter().map(one).collect()
    }

    /// Whether two nodes have the same values.
    fn alike(&self, a: u32, b: u32) -> bool {
        self.class[a as usize].0 == self.class[b as usize].0
    }

    /// Whether the counter of the carry `f` reads the complement of the carry `c` into it: itself, or a sum
    /// of two that has it.
    fn is_flipped(&self, f: &Fact, c: Lit) -> bool {
        let first = &self.sides[0];
        let differ = |l: Lit| self.value(l).1 != self.value(c).1;
        let at = |f: &Fact| f.of.into_iter().find(|l| self.alike(l.node(), c.node()));
        if let Some(l) = at(f) {
            return differ(l);
        }
        let below = f.of.iter().find_map(|&l| {
            let sums = first.sums.get(&l.node()).into_iter().flatten();
            sums.map(|&s| &first.facts[s as usize]).find_map(|s| {
                let of = first.carries_of(inputs(s.of)).iter();
                let (g, at) = of
                    .map(|&g| &first.facts[g as usize])
                    .find_map(|g| Some((g, at(g)?)))?;
                let flip = differ(at);
                let odd = g.of.iter().filter(|l| l.is_compl() != flip).count() % 2 == 1;
                Some(s.out.flip(odd) != l)
            })
        });
        below.unwrap_or(false)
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
                let flip = carry.is_some_and(|c| self.is_flipped(f, c));
                // `s + 1` is `!s + 2 s`: a sum that the next bit reads is its own carry, and the bit is its
                // complement. The first column of a difference has that.
                if let Some(last) = out.last_mut() {
                    let own = f.of.iter().find(|l| l.node() == last.node());
                    *last = own.map_or(*last, |l| !l.flip(flip));
                }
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

/// The chains of sums of one group of sums that are linked, the longest first, at most [`MAX_WORDS`]. A sum is
/// in one chain only. `order` has the last sum first, and `next` what follows each.
fn longest(order: &[u32], next: &Links) -> Vec<Sums> {
    let mut used: BTreeSet<u32> = BTreeSet::new();
    // Per sum, the length of the longest chain from it, the next sum and the carry between.
    let mut best: BTreeMap<u32, (usize, Option<(u32, u32)>)> = BTreeMap::new();
    let mut chains: Vec<Sums> = Vec::new();
    while chains.len() < MAX_WORDS {
        let mut top = (0, 0);
        for &n in order.iter().filter(|n| !used.contains(n)) {
            let mut b = (1, None);
            for &(m, c) in &next[&n] {
                let l = best.get(&m).map_or(0, |b| b.0) + 1;
                if l > b.0 && !used.contains(&m) {
                    b = (l, Some((m, c)));
                }
            }
            if b.0 > top.0 {
                top = (b.0, n);
            }
            best.insert(n, b);
        }
        if top.0 < MIN_BITS {
            break;
        }
        let (mut chain, mut n) = (Vec::new(), top.1);
        loop {
            used.insert(n);
            let link = best[&n].1;
            chain.push((n, link.map(|l| l.1)));
            match link {
                Some((m, _)) if chain.len() < MAX_BITS - 1 => n = m,
                _ => break,
            }
        }
        chains.push(chain);
    }
    chains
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

/// The sums of three nodes that no cut shows, because an input of two adders in a row is gone: in
/// `s = (p + b) + b + k`, with `b` a sign that is in two columns or in two operands, the gate of `s` is
/// `p ^ k`. With `t = p ^ b`, which is the first sum, it is `t ^ b ^ k`.
///
/// `facts` are the sums of one side. The number of new ones is at most [`TWICE`] times two for each.
fn twice(facts: &[Fact]) -> Vec<Fact> {
    let mut out = Vec::new();
    // A sum that is found shows the next one: the sign of a row is in every adder of its column.
    for _ in 0..HIDDEN_ROUNDS {
        out = hidden(facts, &out);
    }
    out
}

/// One round of [`twice`]: `more` is what the round before gave.
fn hidden(facts: &[Fact], more: &[Fact]) -> Vec<Fact> {
    let two = |f: &&Fact| f.of[0].node() == 0;
    // The sums of two by their inputs.
    let mut of_two: BTreeMap<[u32; 2], Lit> = BTreeMap::new();
    for f in facts.iter().filter(two) {
        let [_, x, y] = f.of.map(Lit::node);
        of_two.entry([x, y]).or_insert(f.out);
    }
    // Per node, the pairs that it is the XOR of, and whether of its complement.
    let mut pairs: BTreeMap<u32, Vec<([u32; 2], bool)>> = BTreeMap::new();
    let mut add = |[x, y, z]: [u32; 3], compl: bool| {
        for (n, of) in [(x, [y, z]), (y, [x, z]), (z, [x, y])] {
            let own = pairs.entry(n).or_default();
            if own.len() < TWICE && !own.iter().any(|p| p.0 == of) {
                own.push((of, compl));
            }
        }
    };
    for f in facts.iter().chain(more) {
        let (s, [x, y, z]) = (f.out, f.of.map(Lit::node));
        if x == 0 {
            add([s.node(), y, z], s.is_compl());
            continue;
        }
        for (x, y, z) in [(x, y, z), (x, z, y), (y, z, x)] {
            if let Some(p) = of_two
                .get(&[x, y])
                .filter(|p| ![s.node(), z].contains(&p.node()))
            {
                add([s.node(), p.node(), z], s.is_compl() != p.is_compl());
            }
        }
    }
    let mut out = Vec::new();
    for f in facts.iter().filter(two) {
        let [_, x, y] = f.of.map(Lit::node);
        let s = f.out.node();
        for (p, k) in [(x, y), (y, x)] {
            for &([a, b], compl) in pairs.get(&p).into_iter().flatten() {
                if [a, b].iter().any(|n| [s, k].contains(n)) {
                    continue;
                }
                let mut of = [a, b, k];
                of.sort_unstable();
                out.push(Fact {
                    out: f.out.flip(compl),
                    of: of.map(|n| Lit::new(n, false)),
                    ..*f
                });
            }
        }
    }
    out
}

/// A digest of values up to complement, and whether they were complemented for it.
pub(crate) type Digest = (u64, bool);

/// The digest `d` with the words of `row`. `first` says that they are the first ones.
pub(crate) fn fold(mut d: Digest, first: bool, row: impl Iterator<Item = u64>) -> Digest {
    for (i, w) in row.enumerate() {
        if first && i == 0 {
            d.1 = w & 1 == 1;
        }
        let w = if d.1 { !w } else { w };
        d.0 = sc_sim::mix(d.0 ^ w).wrapping_add(sc_sim::GOLDEN);
    }
    d
}

/// [`BATCH`] words of random patterns, the batch `at` of them.
///
/// Half of the words are uniform, a quarter are mostly 0 and a quarter mostly 1, by turns one bit in 4
/// and in 8: a carry over many bits is hardly ever 1 on uniform patterns, and the two top bits of a
/// signed product differ for one pair of operands only, both with a single 1.
pub(crate) fn mixed(seed: u64, at: u32, leaves: u32) -> Patterns {
    let row = |k: u64| {
        let s = sc_sim::mix(seed ^ (u64::from(at) << 32) ^ k);
        keyed(s, (0..leaves).map(u64::from), BATCH)
    };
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
    pats
}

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
    let shown = shown.chunks(BATCH as usize).map(Some);
    let random = (0..WORDS / BATCH).map(|_| None);
    for (at, fixed) in (0u32..).zip(random.chain(shown)) {
        let mut pats = mixed(seed, at, leaves);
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
            fold(nodes[g], at == 0, v.node(node(g)).iter().copied())
        });
        majority = map_range(keys.len(), |k| {
            let [x, y, z] = keys[k].map(|g| v.node(g));
            std::array::from_fn(|inv| {
                let not = |i: usize| if i == inv { u64::MAX } else { 0 };
                let row = (0..BATCH as usize).map(|w| {
                    let (x, y, z) = (x[w] ^ not(0), y[w] ^ not(1), z[w] ^ not(2));
                    (x & y) | (x & z) | (y & z)
                });
                fold(majority[k][inv], at == 0, row)
            })
        });
    }
    Ok((nodes, majority))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;

    /// A design of many equal units has a place for the word of each: when the longest ones are not proved,
    /// they would take the places of all others in every round. `more` gates are in the logic and in no sum.
    fn words_of(units: u32, more: u32) -> usize {
        const W: u32 = 4;
        let mut c = Cone::new(2 * W * units, 0);
        let l: Vec<Lit> = (0..2 * W * units).map(|i| c.leaf(i).unwrap()).collect();
        let mut roots = Vec::new();
        for side in 0..2 {
            if side == 1 {
                c.second_side();
            }
            for x in l.chunks(2 * W as usize) {
                let (x, y) = x.split_at(W as usize);
                let mut k = Lit::FALSE;
                for (&a, &b) in x.iter().zip(y) {
                    let p = c.xor(a, b).unwrap();
                    roots.push(c.xor(p, k).unwrap().node());
                    // The carry in other gates on each side.
                    let (g, t) = (
                        c.and(a, b).unwrap(),
                        if side == 0 {
                            p
                        } else {
                            !c.and(!a, !b).unwrap()
                        },
                    );
                    let t = c.and(t, k).unwrap();
                    k = !c.and(!g, !t).unwrap();
                }
                roots.push(k.node());
            }
        }
        let mut last = l[0];
        for k in 0..more as usize {
            last = c.and(!last, l[k % l.len()]).unwrap();
        }
        roots.push(last.node());
        let logic = Logic::new(&c, &vec![true; c.len()], |l| l, roots.into_iter());
        let adders = Adders::new(&logic, (1, &[]), &|_| 0).unwrap();
        adders.words(Carries::None).len()
    }

    #[test]
    fn a_large_design_has_a_place_for_the_word_of_each_unit() {
        let places = u32::try_from(MAX_WORDS).unwrap();
        let nodes = u32::try_from(WORD_NODES).unwrap();
        assert_eq!(words_of(places + 9, 0), MAX_WORDS);
        assert_eq!(words_of(places + 9, (places + 9) * nodes), MAX_WORDS + 9);
    }
}
