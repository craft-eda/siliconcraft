//! Entries for the gold register bits that no name and no record gives.
//!
//! The method is the correspondence of registers by partition refinement
//! \[@vaneijk00\], over the flops of the netlist and the open bits. Bits that had the same values
//! (up to complement) in every sample from reset are one class, and those that never changed are
//! one class with the constant 0. A round takes random states in which the whole partition holds,
//! does one step, and splits every class whose members are then different. A relation that holds in
//! every reachable state and that a step keeps is never split: it holds in the samples, so the
//! partition is coarser than it, so it holds in every state that is taken. That is what a longer
//! run from reset cannot give: registers that no short run moves are told apart by states that
//! the run never reaches.
//!
//! An open bit whose values in the samples are those of no flop, or that a round takes out of its
//! class, tries the flops of the other bits of its register, one after the other. An undefined value
//! that a register stored is a reason: the netlist has another value there. Where the next value of
//! an open bit is undefined, several parts of a class that splits can agree with it; it takes the
//! first and tries the others when that one is wrong.
//!
//! Then the points of the open bits are asked alone. A failure shows a state of the map; it is
//! completed to a state of the partition and refines it too. A failure that splits nothing takes
//! the next flop of the class, and what still fails in the last round is no entry.
//!
//! The partition can say too much: a flop that moves only after a rare input is a constant in it for ever.
//! A point knows nothing of that, so its failure is often a state where such a flop has the other value,
//! and completed to a state of the partition it shows nothing. So the failures are looked at as they are
//! too ([`Refine::agreeing`]): a flop of the class that has the next value of the open bit in all these
//! states is its next guess.
//!
//! Nothing is trusted: an entry is a guess that its point has to prove. An undefined bit of gold
//! splits nothing.
//!
//! Cost: a round is one simulation of [`WORDS`] words of the logic that the open classes read, [`WIDE`] words
//! a task. Memory: 12 bytes for each gate of that logic, for each thread the values that are live at once
//! ([`Part`]), and the next values.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_kernel::{Job, try_map};
use craft_model::step::Step;
use craft_model_aig::Lit;

use super::graph::mix;
use super::map::{Entry, RegisterMap, Source, constant};
use super::points::{self, Answer, Effort, Point, Values};
use super::program::Part;
use super::report::name_of;
use super::samples::{self, Trail};
use super::view::{WIDE, Words};

/// The words of 64 states of one round.
const WORDS: usize = 16;

/// The rounds of random states at most, and the rounds without a split after which they end.
const ROUNDS: u32 = 64;
const QUIET: u32 = 4;

/// The rounds in which the points of the guesses are asked, at most.
const ASKED: u32 = 24;

/// The flops of a class that are tried for one bit, at most.
const TRIED: usize = 8;

/// The flops of its register that an open bit without a class tries, at most.
const NEAR: usize = 8;

/// The class of the constant 0.
const CONSTANT: u32 = 0;

/// What each open bit can take without a class: a flop (`None` for the constant 0), complemented or
/// not.
type Spares = BTreeMap<usize, Vec<(Option<usize>, bool)>>;

/// A member of a class: its value is that of the class, complemented when `flip` is set.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Member {
    class: u32,
    flip: bool,
}

/// The values of one row of states.
type Row = [u64; WORDS];

/// The next values of the flops, and those of the open bits with where they are undefined.
type Next = (Vec<Row>, Vec<(Row, Row)>);

/// The values of `states` in the lanes of the rows, one state after the other and then from the first one
/// again: by variable the lanes that have a value, and it.
fn lanes(states: &[Values]) -> BTreeMap<u32, (Row, Row)> {
    let mut known: BTreeMap<u32, (Row, Row)> = BTreeMap::new();
    for (lane, state) in (0..WORDS * 64).zip(states.iter().cycle()) {
        let (w, bit) = (lane / 64, 1 << (lane % 64));
        for (v, x) in state.iter() {
            let (has, value) = known.entry(v).or_default();
            has[w] |= bit;
            value[w] |= if x { bit } else { 0 };
        }
    }
    known
}

/// How many letters the names of a gold bit and of a flop have in common at both ends.
fn alike(gold: &str, flop: &str) -> usize {
    let [a, b] = [(gold, "gold."), (flop, "impl.")].map(|(n, side)| n.trim_start_matches(side));
    let starts = a.bytes().zip(b.bytes());
    let ends = a.bytes().rev().zip(b.bytes().rev());
    starts.take_while(|(a, b)| a == b).count() + ends.take_while(|(a, b)| a == b).count()
}

/// The partition.
struct Classes {
    /// The flops of the netlist, by position in [`Step::imp`].
    flops: Vec<Member>,
    /// The open gold bits that are in a class, by position in [`Step::gold`].
    gold: BTreeMap<usize, Member>,
    /// What an open bit takes when it has no class: a flop of its register (`None` for the
    /// constant 0), complemented or not, the last one first.
    spare: Spares,
    /// The number of classes.
    count: u32,
}

impl Classes {
    /// The classes of the samples from reset.
    fn new(
        step: &Step,
        map: &RegisterMap,
        trail: &Trail,
        open: &[usize],
        at: &Places,
    ) -> (Classes, Spares) {
        let mut of_shape: BTreeMap<u64, u32> = BTreeMap::new();
        let mut count = CONSTANT + 1;
        let mut class = |shape: Option<u64>| {
            let new = count;
            let c = match shape {
                Some(s) => *of_shape.entry(s).or_insert(new),
                None => new,
            };
            count += u32::from(c == new);
            c
        };
        let flops: Vec<Member> = step
            .imp
            .iter()
            .map(|l| match trail.of(&step.aig, l.var()) {
                Some(t) if !t.changes => Member {
                    class: CONSTANT,
                    flip: t.first,
                },
                Some(t) => Member {
                    class: class(Some(t.shape)),
                    flip: t.first,
                },
                None => Member {
                    class: class(None),
                    flip: false,
                },
            })
            .collect();
        let gold: BTreeMap<usize, Member> = open
            .iter()
            .filter_map(|k| {
                let t = trail.of(&step.aig, step.gold[*k].latch.var())?;
                let class = if t.changes {
                    *of_shape.get(&t.shape)?
                } else {
                    CONSTANT
                };
                let flip = t.first;
                Some((*k, Member { class, flip }))
            })
            .collect();
        let mut leader: BTreeMap<u32, usize> = BTreeMap::new();
        for (f, m) in flops.iter().enumerate() {
            leader.entry(m.class).or_insert(f);
        }
        let own = |k: usize| {
            let m: &Member = gold.get(&k).filter(|m: &&Member| m.class != CONSTANT)?;
            let f = *leader.get(&m.class)?;
            Some((Some(f), flops[f].flip != m.flip))
        };
        let spare: Spares = open
            .iter()
            .map(|k| {
                let near = map.near(step, *k).into_iter().take(NEAR);
                let mut list: Vec<(Option<usize>, bool)> = near
                    .filter_map(|v| at.of(v))
                    .flat_map(|f| [(Some(f), false), (Some(f), true)])
                    .chain([(None, false), (None, true)])
                    .chain(own(*k))
                    .collect();
                list.reverse();
                (*k, list)
            })
            .collect();
        let mut out = Classes {
            flops,
            gold,
            spare: spare.clone(),
            count,
        };
        for k in open {
            if !out.gold.contains_key(k) {
                out.take_spare(*k);
            }
        }
        (out, spare)
    }

    /// Fills the spares of the open bits that have none left again and gives each its first. Returns
    /// how many there are.
    fn retry(&mut self, spare: &Spares) -> usize {
        let none: Vec<usize> = spare
            .keys()
            .filter(|k| !self.gold.contains_key(k))
            .copied()
            .collect();
        for k in &none {
            self.spare.insert(*k, spare[k].clone());
            self.take_spare(*k);
        }
        none.len()
    }

    /// Gives open bit `k` the class of its next spare, if one is left.
    fn take_spare(&mut self, k: usize) {
        let next = self.spare.get_mut(&k).and_then(Vec::pop);
        let class = next.map(|(flop, not)| match flop {
            Some(f) => Member {
                class: self.flops[f].class,
                flip: self.flops[f].flip != not,
            },
            None => Member {
                class: CONSTANT,
                flip: not,
            },
        });
        match class {
            Some(m) => self.gold.insert(k, m),
            None => self.gold.remove(&k),
        };
    }

    /// Splits the classes by the next values of their members. `flops` has a row for the flops in
    /// `live`; the open bits have a value and an "undefined" row. Returns whether a class split
    /// or an open bit left its class.
    fn split(&mut self, live: &[usize], flops: &[Row], gold: &[(Row, Row)]) -> bool {
        // The parts of each class in the order of the flops, and the part of each row. The constant
        // is a part of its class.
        let zero = [0; WORDS];
        // Each part has its row, its class and its first flop.
        let mut parts: BTreeMap<u32, Vec<(Row, u32, Option<usize>)>> = BTreeMap::new();
        let mut part_of: BTreeMap<(u32, Row), u32> = BTreeMap::new();
        parts.insert(CONSTANT, vec![(zero, CONSTANT, None)]);
        part_of.insert((CONSTANT, zero), CONSTANT);
        let mut changed = false;
        for (k, r) in live.iter().zip(flops) {
            let m = &mut self.flops[*k];
            let r = flipped(r, m.flip);
            let class = m.class;
            m.class = *part_of.entry((class, r)).or_insert_with(|| {
                // The first part keeps the number of the class.
                let of = parts.entry(class).or_default();
                let c = if of.is_empty() {
                    class
                } else {
                    changed = true;
                    self.count += 1;
                    self.count - 1
                };
                of.push((r, c, Some(*k)));
                c
            });
        }
        let mut left = Vec::new();
        for ((k, m), (r, undefined)) in self.gold.iter_mut().zip(gold) {
            let r = flipped(r, m.flip);
            // A class without a live flop has one flop, which is no part yet: it splits nothing.
            let Some(of) = parts.get(&m.class) else {
                continue;
            };
            let part = if *undefined == zero {
                part_of.get(&(m.class, r)).copied()
            } else {
                let agrees = |p: &Row| (0..WORDS).all(|w| (p[w] ^ r[w]) & !undefined[w] == 0);
                let mut agreeing = of.iter().filter(|p| agrees(&p.0));
                let first = agreeing.next().map(|p| p.1);
                // The other parts that agree are tried when the first turns out to be wrong.
                let list = self.spare.entry(*k).or_default();
                let at = list.len();
                for (_, _, f) in agreeing.take(TRIED) {
                    let not = f.is_some_and(|f| self.flops[f].flip) != m.flip;
                    if !list.contains(&(*f, not)) {
                        list.insert(at, (*f, not));
                    }
                }
                first
            };
            match part {
                Some(c) => {
                    changed |= c != m.class;
                    m.class = c;
                }
                None => left.push(*k),
            }
        }
        for k in &left {
            self.take_spare(*k);
        }
        changed || !left.is_empty()
    }

    /// The entries to try for the open bits: the constant, then the flops of the register that had
    /// the same values in the samples; or the flops of the class, those that stand for a near bit of
    /// the same register first.
    fn guesses(&self, step: &Step, map: &RegisterMap, trail: &Trail) -> BTreeMap<usize, Vec<Lit>> {
        let mut members: BTreeMap<u32, Vec<(Lit, bool)>> = BTreeMap::new();
        for (l, m) in step.imp.iter().zip(&self.flops) {
            members.entry(m.class).or_default().push((*l, m.flip));
        }
        let mut out = BTreeMap::new();
        for (k, m) in &self.gold {
            let near = map.near(step, *k);
            if m.class == CONSTANT {
                // A flop of its register that never moved in the samples either: a rare state can
                // tell it from the constant.
                let own = trail.of(&step.aig, step.gold[*k].latch.var());
                let like = near.iter().filter_map(|v| {
                    let (t, own) = (trail.of(&step.aig, *v)?, own?);
                    (t.shape == own.shape).then(|| Lit::new(*v, t.first != own.first))
                });
                let first = constant(m.flip);
                out.insert(*k, std::iter::once(first).chain(like).take(TRIED).collect());
                continue;
            }
            let mut list: Vec<(usize, Lit)> = members
                .get(&m.class)
                .into_iter()
                .flatten()
                .map(|(l, flip)| {
                    let l = Lit::new(l.var(), *flip != m.flip);
                    let at = near.iter().position(|v| *v == l.var());
                    (at.unwrap_or(usize::MAX), l)
                })
                .collect();
            list.sort_by_key(|x| x.0);
            list.truncate(TRIED);
            if !list.is_empty() {
                out.insert(*k, list.into_iter().map(|x| x.1).collect());
            }
        }
        out
    }
}

fn flipped(r: &Row, flip: bool) -> Row {
    if flip { r.map(|x| !x) } else { *r }
}

/// The position of each flop in [`Step::imp`] plus 1, by variable; 0 for another variable.
struct Places(Vec<u32>);

impl Places {
    fn new(step: &Step) -> Places {
        let mut at = vec![0; step.aig.num_vars() as usize + 1];
        for (l, k) in step.imp.iter().zip(1..) {
            at[l.var() as usize] = k;
        }
        Places(at)
    }

    fn of(&self, v: u32) -> Option<usize> {
        (self.0[v as usize] as usize).checked_sub(1)
    }
}

/// The known lanes of a word and their values, by class or by variable.
type Known = BTreeMap<u32, (u64, u64)>;

/// The states of one word of a round.
struct Given {
    salt: u64,
    classes: Known,
    others: Known,
    /// The resets that are held, by variable, with their value.
    resets: Vec<(u32, u64)>,
}

impl Given {
    fn random(&self, kind: u64, n: u32) -> u64 {
        mix(self.salt ^ mix(kind << 32 | u64::from(n)))
    }
}

/// The known lanes, and `r` in the others.
fn fill(known: Option<&(u64, u64)>, r: u64) -> u64 {
    match known {
        Some((k, x)) => x | (!k & r),
        None => r,
    }
}

/// Where the states of a round come from.
enum States<'a> {
    /// Random values of the classes and the inputs.
    Random,
    /// The values of failed points, completed with random ones.
    Failed(&'a [Values]),
}

/// The refinement of one run.
struct Refine<'a> {
    step: &'a Step,
    map: &'a RegisterMap,
    seed: u64,
    classes: Classes,
    /// All spares of each open bit.
    spare: Spares,
    /// The flops whose next value is looked at: those that share a class with another member.
    live: Vec<usize>,
    /// The open bits.
    open: Vec<usize>,
    at: Places,
    /// The logic of the next values of the flops in `live`, then for each open bit of its next value and where it
    /// is undefined.
    logic: Part,
    /// The rounds so far, which name the random values.
    rounds: u32,
}

impl<'a> Refine<'a> {
    fn new(
        step: &'a Step,
        map: &'a RegisterMap,
        trail: &Trail,
        open: &[usize],
        seed: u64,
    ) -> Refine<'a> {
        let at = Places::new(step);
        let (classes, all) = Classes::new(step, map, trail, open, &at);
        let mut size: BTreeMap<u32, u32> = BTreeMap::new();
        size.insert(CONSTANT, 1);
        for m in classes.flops.iter().chain(classes.gold.values()) {
            *size.entry(m.class).or_default() += 1;
        }
        let spare: BTreeSet<Option<usize>> = all.values().flatten().map(|s| s.0).collect();
        let live: Vec<usize> = (0..step.imp.len())
            .filter(|k| size[&classes.flops[*k].class] > 1 || spare.contains(&Some(*k)))
            .collect();
        let roots = live
            .iter()
            .map(|k| step.next_of(step.imp[*k].var()).unwrap_or(Lit::FALSE))
            .chain(open.iter().flat_map(|k| {
                let g = &step.gold[*k];
                [g.next, g.undefined]
            }));
        let logic = Part::new(step, roots);
        Refine {
            step,
            map,
            seed,
            live,
            at,
            logic,
            open: open.to_vec(),
            spare: all,
            classes,
            rounds: 0,
        }
    }

    /// One word of the values of the classes, the inputs and the gold bits without a class in the
    /// failed states `some`, 64 at most: known bits and their values.
    fn given(&self, some: &[Values]) -> (Known, Known) {
        let mut classes = Known::default();
        let mut others = Known::default();
        for (lane, state) in (0..64).zip(some.iter().cycle()) {
            for (v, x) in state.iter() {
                let (word, x) = match self.at.of(v) {
                    Some(k) => {
                        let m = self.classes.flops[k];
                        (classes.entry(m.class).or_default(), x != m.flip)
                    }
                    None => (others.entry(v).or_default(), x),
                };
                // The first flop of a class says its value: the state is one of the partition.
                if word.0 >> lane & 1 == 0 {
                    word.0 |= 1 << lane;
                    word.1 |= u64::from(x) << lane;
                }
            }
        }
        (classes, others)
    }

    /// What names the values of word `w` of the states of this round.
    fn word(&self, states: &States<'_>, w: usize) -> Given {
        let salt = mix(self.seed ^ u64::from(self.rounds) << 32 ^ w as u64);
        let (classes, others) = match states {
            States::Random => (Known::default(), Known::default()),
            States::Failed(all) => {
                let part = all.chunks(64).nth(w);
                self.given(part.unwrap_or(&all[..all.len().min(64)]))
            }
        };
        // The resets are inactive in all words but one.
        let resets = { self.step.resets.iter() }
            .filter(|_| w != 0)
            .map(|r| (r.2.var(), if r.1 { 0 } else { u64::MAX }))
            .collect();
        Given {
            salt,
            classes,
            others,
            resets,
        }
    }

    /// The value of the variable `v`, which is no gate, in the states `of`.
    fn leaf(&self, of: &Given, v: u32) -> u64 {
        let member = |m: Member| {
            let x = if m.class == CONSTANT {
                0
            } else {
                fill(of.classes.get(&m.class), of.random(1, m.class))
            };
            if m.flip { !x } else { x }
        };
        let flop = |v: u32| self.at.of(v).map(|k| member(self.classes.flops[k]));
        if let Some(x) = flop(v) {
            return x;
        }
        if let Some(k) = self.map.bit(v) {
            if let Some(l) = self.map.stands_for(v) {
                let x = if l.is_const() {
                    0
                } else {
                    flop(l.var()).unwrap_or(0)
                };
                return if l.is_negated() { !x } else { x };
            }
            if let Some(m) = self.classes.gold.get(&k) {
                return member(*m);
            }
        }
        let idle = of.resets.iter().find(|r| r.0 == v);
        fill(
            of.others.get(&v),
            idle.map_or_else(|| of.random(2, v), |r| r.1),
        )
    }

    /// The next values of the flops in `live`, and for each open bit its next value and where that is
    /// undefined. `leaf` gives the value of a variable, which is no gate, in a word of states.
    fn next(&self, leaf: &(dyn Fn(usize, u32) -> u64 + Sync)) -> Result<Next, Diagnostic> {
        let words: Vec<usize> = (0..WORDS).step_by(WIDE).collect();
        // Some words at once: a gate that is not in the cache costs as much as for one.
        let found = try_map(&words, |_, first| {
            Ok(self.logic.run(&mut Words, &mut |_, v| {
                std::array::from_fn(|k| leaf(first + k, v))
            }))
        })?;
        let row = |i: usize| -> Row { std::array::from_fn(|w| found[w / WIDE][i][w % WIDE]) };
        let gold = (0..self.open.len()).map(|i| self.live.len() + 2 * i);
        Ok((
            (0..self.live.len()).map(row).collect(),
            gold.map(|i| (row(i), row(i + 1))).collect(),
        ))
    }

    /// One round. Returns whether something split.
    fn round(&mut self, states: &States<'_>) -> Result<bool, Diagnostic> {
        self.rounds += 1;
        let of: Vec<Given> = (0..WORDS).map(|w| self.word(states, w)).collect();
        let (flops, gold) = self.next(&|w, v| self.leaf(&of[w], v))?;
        // The bits without a class have no part in the round.
        let gold: Vec<(Row, Row)> = { self.open.iter().zip(gold) }
            .filter(|(k, _)| self.classes.gold.contains_key(k))
            .map(|(_, rows)| rows)
            .collect();
        Ok(self.classes.split(&self.live, &flops, &gold))
    }

    /// For the bits `wrong`, whose points fail with the guesses `now` in the states `failed`, a flop of the
    /// class that has the next value of the bit wherever the guess is wrong.
    ///
    /// The first half of the words has the states as they are. In the second half an eighth of the values is
    /// another one, and the flops that stand for no bit with an entry or a right guess have the value of their
    /// class, as the wrong bits have. So these are states of the right map too, whichever of the flops the
    /// bits have there, and a flop that has another next value in one of them is the wrong one. Of the
    /// others the one is taken that differs in the fewest states of the first half, where a bit has the
    /// value of its guess, and then the one whose name is most alike.
    fn agreeing(
        &mut self,
        now: &BTreeMap<usize, Lit>,
        wrong: &[usize],
        failed: &[Values],
    ) -> Result<BTreeMap<usize, Lit>, Diagnostic> {
        if failed.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.rounds += 1;
        let known = lanes(failed);
        let wrong_bits: BTreeSet<usize> = wrong.iter().copied().collect();
        let right = now.iter().filter(|(k, _)| !wrong_bits.contains(k));
        let named = (0..self.step.gold.len()).filter_map(|k| self.map.entry(k));
        let paired: BTreeSet<u32> = { named.map(|e| e.to.var()) }
            .chain(right.map(|(_, l)| l.var()))
            .collect();
        let salt = |w: usize| mix(self.seed ^ u64::from(self.rounds) << 32 ^ w as u64);
        let random = |w: usize, kind: u64, v: u32| mix(salt(w) ^ mix(kind << 32 | u64::from(v)));
        let is_whole = |w: usize| w < WORDS / 2;
        let member = |w: usize, m: Member| {
            let x = match m.class {
                CONSTANT => 0,
                c => random(w, 1, c),
            };
            if m.flip { !x } else { x }
        };
        let value = |w: usize, v: u32| {
            let (has, x) = known.get(&v).map_or((0, 0), |k| (k.0[w], k.1[w]));
            if is_whole(w) {
                return fill(Some(&(has, x)), random(w, 2, v));
            }
            if let Some(f) = self.at.of(v).filter(|_| !paired.contains(&v)) {
                return member(w, self.classes.flops[f]);
            }
            let other = (3..6).fold(u64::MAX, |m, kind| m & random(w, kind, v));
            fill(Some(&(has & !other, x & !other)), random(w, 2, v))
        };
        let read = |w: usize, l: Lit| {
            let x = if l.is_const() { 0 } else { value(w, l.var()) };
            if l.is_negated() { !x } else { x }
        };
        let leaf = |w: usize, v: u32| {
            if let Some(l) = self.map.stands_for(v) {
                return read(w, l);
            }
            let Some(k) = self.map.bit(v) else {
                return value(w, v);
            };
            let class = self.classes.gold.get(&k).filter(|_| !is_whole(w));
            match (class.filter(|_| wrong_bits.contains(&k)), now.get(&k)) {
                (Some(m), _) => member(w, *m),
                (None, Some(l)) => read(w, *l),
                (None, None) => value(w, v),
            }
        };
        let (flops, gold) = self.next(&leaf)?;
        let name = |l: Lit| name_of(self.step, l.var());
        let found = try_map(wrong, |_, k| {
            let (Some(m), Ok(at)) = (self.classes.gold.get(k), self.open.binary_search(k)) else {
                return Ok(None);
            };
            let (next, undefined) = &gold[at];
            let var = self.step.gold[*k].latch.var();
            let own: Row = std::array::from_fn(|w| leaf(w, var));
            let one = |(f, row): (&usize, &Row)| {
                let flop = self.classes.flops[*f];
                if flop.class != m.class {
                    return None;
                }
                let to = Lit::new(self.step.imp[*f].var(), flop.flip != m.flip);
                let row = flipped(row, to.is_negated());
                // Only the states count in which the flop has the value of the bit.
                let counts = |w: usize| !(read(w, to) ^ own[w]) & !undefined[w];
                let differs = |w: usize| (row[w] ^ next[w]) & counts(w);
                // A flop that never changes with the bit says nothing.
                let changes = |w: usize| (next[w] ^ own[w]) & counts(w) != 0;
                let mut other = WORDS / 2..WORDS;
                if other.clone().any(|w| differs(w) != 0) || !other.any(changes) {
                    return None;
                }
                Some((
                    to,
                    (0..WORDS / 2).map(|w| differs(w).count_ones()).sum::<u32>(),
                ))
            };
            let all = self.live.iter().zip(&flops).filter_map(one);
            let own = name(self.step.gold[*k].latch);
            let best =
                all.min_by_key(|(l, differs)| (*differs, Reverse(alike(&own, &name(*l))), l.var()));
            Ok(best.map(|x| x.0))
        })?;
        let found = wrong.iter().zip(found);
        Ok(found.filter_map(|(k, l)| Some((*k, l?))).collect())
    }

    /// [`Refine::settle`], and again for the bits that lost every spare, as long as one of them finds
    /// a class: a right one fails while a bit that it reads is still wrong.
    fn settle_all(&mut self) -> Result<(), Diagnostic> {
        self.settle()?;
        let mut before = usize::MAX;
        loop {
            let left = self.classes.retry(&self.spare);
            if left == 0 || left >= before {
                return Ok(());
            }
            before = left;
            self.settle()?;
        }
    }

    /// Rounds of random states until a few of them split nothing.
    fn settle(&mut self) -> Result<(), Diagnostic> {
        let mut quiet = 0;
        for _ in 0..ROUNDS {
            quiet = if self.round(&States::Random)? {
                0
            } else {
                quiet + 1
            };
            if quiet == QUIET {
                break;
            }
        }
        Ok(())
    }
}

/// What the search for entries did.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Guessed {
    /// The bits that a cone reads and that had no entry.
    pub(super) open: u64,
    /// The entries that were made and hold for a step.
    pub(super) made: u64,
    /// The rounds of the refinement.
    pub(super) rounds: u64,
}

/// Adds entries to `map` for the gold register bits that a cone reads and that have none.
///
/// # Errors
/// A diagnostic of the job.
pub(super) fn complete(
    step: &Step,
    map: &mut RegisterMap,
    reset_steps: u32,
    effort: &Effort,
    job: &Job,
) -> Result<Guessed, Diagnostic> {
    let open = points::without_entry(step, map);
    let mut out = Guessed {
        open: open.len() as u64,
        ..Guessed::default()
    };
    if open.is_empty() {
        return Ok(out);
    }
    let named = map.clone();
    let trail = &samples::beside(step, &named, &open, reset_steps, effort.seed)?;
    let mut refine = Refine::new(step, &named, trail, &open, effort.seed);
    refine.settle_all()?;
    let mut all = refine.classes.guesses(step, &named, trail);
    let mut now: BTreeMap<usize, Lit> = all.iter().map(|(k, l)| (*k, l[0])).collect();
    // The guesses that the classes do not give.
    let mut found: BTreeMap<usize, Lit> = BTreeMap::new();
    for round in 1..=ASKED {
        *map = named.clone();
        for (k, to) in &now {
            let source = Source::Samples;
            map.set(*k, Entry { to: *to, source });
        }
        let bits: Vec<usize> = now.keys().copied().collect();
        let list: Vec<Point> = bits
            .iter()
            .filter_map(|k| Point::register(step, map, *k))
            .collect();
        if list.is_empty() {
            break;
        }
        let r = points::prove(step, map, &list, (None, false), effort, job)?;
        let mut wrong = Vec::new();
        let mut states = Vec::new();
        for (k, a) in bits.into_iter().zip(r.answers) {
            if let Answer::Fails(values) = a {
                wrong.push(k);
                states.extend(values);
            }
        }
        if wrong.is_empty() {
            break;
        }
        if round == ASKED {
            for k in &wrong {
                now.remove(k);
                map.remove(*k);
            }
            break;
        }
        found.retain(|k, _| !wrong.contains(k));
        found.extend(refine.agreeing(&now, &wrong, &states)?);
        if refine.round(&States::Failed(&states))? {
            refine.settle_all()?;
            all = refine.classes.guesses(step, &named, trail);
            now.retain(|k, _| all.contains_key(k));
            for (k, list) in &all {
                let to = now.entry(*k).or_insert(list[0]);
                if !list.contains(to) {
                    *to = list[0];
                }
            }
        } else {
            // The class says nothing more: the next flop of it, or no entry.
            for k in wrong {
                let next = all.get(&k).and_then(|list| {
                    let at = list.iter().position(|l| Some(l) == now.get(&k))?;
                    list.get(at + 1)
                });
                match next {
                    Some(l) => now.insert(k, *l),
                    None => now.remove(&k),
                };
            }
        }
        now.extend(found.iter().map(|(k, l)| (*k, *l)));
    }
    out.made = now.len() as u64;
    out.rounds = u64::from(refine.rounds);
    Ok(out)
}
