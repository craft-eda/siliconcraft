//! Facts about flops of the netlist: a group of them holds one of a few values in every state after the
//! reset phase.
//!
//! The candidates are the facts that the RTL mapping reads off the source (`sc_equiv_model::facts`): the
//! values of an enum type, for example. They are about register bits of gold, and the entries of the
//! register map turn them into facts about flops ([`Candidate::on_flops`]). The netlist has two values
//! and no choice, so such a fact is about its runs alone. Nothing here is trusted: a fact is a claim of
//! the check like any other, and a false one is dropped (`super::Run::find_facts`).
//!
//! A flop is in one fact at most. Facts that share a flop are joined to one ([`join`]), with the values
//! that all of them allow.
//!
//! Cost: linear in the candidates and their values, and one walk over the logic that is read
//! ([`select`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_equiv_aig::Lit;
use sc_equiv_aig::aig::Node;
use sc_equiv_model::facts::Facts;
use sc_equiv_model::ir::{Bit4, Bits4, ModuleId};
use sc_equiv_model::miter::RegBitRef;
use sc_equiv_model::step::Step;

use super::map::RegisterMap;
use super::points::Point;
use super::view::Logic;

/// The most candidates. The facts of a design past them are left out, and counted.
const MAX_CANDIDATES: usize = 1 << 16;
/// The most values of a joined fact. A fact that would make more is left out.
const MAX_VALUES: usize = 256;

/// One value of a group: a bit for each flop, `None` for 0 or 1.
pub(super) type Value = Vec<Option<bool>>;

/// A group of flops of the netlist and the values that they hold.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct Fact {
    /// The flops, by variable, in ascending order.
    pub(super) flops: Vec<u32>,
    /// The values, in ascending order.
    pub(super) values: Vec<Value>,
}

/// A fact of the RTL on the registers of one instance.
#[derive(Clone, Debug)]
pub(super) struct Candidate {
    /// The gold register bits, by position in [`Step::gold`], and whether the fact is about the
    /// complement.
    bits: Vec<(usize, bool)>,
    /// The values, shared by all instances.
    values: Arc<Vec<Value>>,
    /// The construct of the source.
    pub(super) source: Arc<str>,
}

/// The first register of each instance in the flattened design, by module, in flat order. `origins` has
/// the module of each register and its position there.
fn first_registers(origins: &[(ModuleId, u32)]) -> BTreeMap<ModuleId, Vec<u32>> {
    let mut bases: BTreeMap<ModuleId, Vec<u32>> = BTreeMap::new();
    for (i, &(module, local)) in origins.iter().enumerate() {
        if local == 0 {
            bases
                .entry(module)
                .or_default()
                .push(u32::try_from(i).unwrap_or(u32::MAX));
        }
    }
    bases
}

/// The cubes of a fact with `None` for a bit of either value.
fn cubes(f: &sc_equiv_model::facts::Fact) -> Vec<Vec<Option<bool>>> {
    let bit = |b: &Bit4| match b {
        Bit4::Zero => Some(false),
        Bit4::One => Some(true),
        Bit4::X | Bit4::Z => None,
    };
    let cube = |c: &Bits4| c.bits().iter().map(bit).collect();
    f.allowed.iter().map(cube).collect()
}

/// The facts of the RTL mapping on the register bits of every instance, and how many were left out.
pub(super) fn candidates(step: &Step, facts: &Facts) -> (Vec<Candidate>, u64) {
    let at: BTreeMap<RegBitRef, usize> = if facts.modules.iter().all(Vec::is_empty) {
        BTreeMap::new()
    } else {
        step.gold.iter().map(|g| g.bit).zip(0..).collect()
    };
    let first = first_registers(&step.gold_origins);
    let mut out = Vec::new();
    let mut left = 0;
    for (module, of_module) in (0..).zip(&facts.modules) {
        let instances = first.get(&ModuleId(module));
        for f in of_module {
            let (values, source) = (Arc::new(cubes(f)), Arc::from(f.source.as_str()));
            for base in instances.into_iter().flatten() {
                if out.len() == MAX_CANDIDATES {
                    left += 1;
                    continue;
                }
                let bits = f.bits.iter().map(|b| {
                    let reg = base.checked_add(b.reg)?;
                    let bit = RegBitRef { reg, bit: b.bit };
                    Some((*at.get(&bit)?, b.inverted))
                });
                if let Some(bits) = bits.collect() {
                    out.push(Candidate {
                        bits,
                        values: Arc::clone(&values),
                        source: Arc::clone(&source),
                    });
                }
            }
        }
    }
    (out, left)
}

/// Two values that contradict each other.
struct Apart;

/// `a` and `b` together.
fn meet(a: Option<bool>, b: Option<bool>) -> Result<Option<bool>, Apart> {
    match (a, b) {
        (Some(x), Some(y)) if x != y => Err(Apart),
        (x, y) => Ok(x.or(y)),
    }
}

impl Fact {
    fn new(flops: Vec<u32>, mut values: Vec<Value>) -> Fact {
        values.sort_unstable();
        values.dedup();
        Fact { flops, values }
    }

    /// Whether the fact says something: some state is none of its values, and one is.
    fn says_something(&self) -> bool {
        let n = self.flops.len();
        let full = |v: &Value| v.iter().all(Option::is_some);
        let any = |v: &Value| v.iter().all(Option::is_none);
        // The values are different, so as many full ones as there are states are all states.
        let all = n < 32 && self.values.len() >= 1 << n && self.values.iter().all(full);
        !self.values.is_empty() && !all && !self.values.iter().any(any)
    }

    /// Whether the flops have one of the values, with the bits `of`.
    pub(super) fn has(&self, of: &[bool]) -> bool {
        let fits = |v: &Value| v.iter().zip(of).all(|(v, b)| v.is_none_or(|v| v == *b));
        self.values.iter().any(fits)
    }

    /// Whether the flops start at one of the values, each at a constant or at any value (`None`). As the
    /// checker says it: one value has the constants and leaves the other flops open.
    pub(super) fn holds_from(&self, starts: &[Option<bool>]) -> bool {
        let fits = |v: &Value| v.iter().zip(starts).all(|(v, s)| v.is_none() || v == s);
        self.values.iter().any(fits)
    }

    /// 1 where `bits` have one of the values. The gates are those that the checker makes.
    pub(super) fn holds<L: Logic>(&self, g: &mut L, bits: &[L::V]) -> L::V {
        let mut any = g.constant(false);
        for value in &self.values {
            let mut all = g.constant(true);
            for (b, one) in bits.iter().zip(value) {
                if let Some(one) = one {
                    let b = if *one { b.clone() } else { g.not(b) };
                    all = g.and(&all, &b);
                }
            }
            any = or(g, &any, &all);
        }
        any
    }

    /// `bits` where they have one of the values, else the first value, as the checker makes them.
    pub(super) fn legal<L: Logic>(&self, g: &mut L, bits: &[L::V]) -> Vec<L::V> {
        let holds = self.holds(g, bits);
        let wrong = g.not(&holds);
        let first = self.values.first().into_iter().flatten();
        let bits = bits.iter().zip(first);
        bits.map(|(b, one)| match one {
            Some(true) => or(g, b, &wrong),
            _ => g.and(b, &holds),
        })
        .collect()
    }

    /// The values that both allow, on the flops of both. `None` when there are too many.
    fn and(&self, other: &Fact) -> Option<Fact> {
        let flops: BTreeSet<u32> = self.flops.iter().chain(&other.flops).copied().collect();
        let flops: Vec<u32> = flops.into_iter().collect();
        let place = |f: &Fact| -> Vec<Option<usize>> {
            let at = |v: &u32| f.flops.binary_search(v).ok();
            flops.iter().map(at).collect()
        };
        let (a, b) = (place(self), place(other));
        let mut values = BTreeSet::new();
        for (x, y) in (self.values.iter()).flat_map(|x| other.values.iter().map(move |y| (x, y))) {
            let bit = |(i, j): (&Option<usize>, &Option<usize>)| {
                meet(i.and_then(|i| x[i]), j.and_then(|j| y[j]))
            };
            if let Ok(v) = a.iter().zip(&b).map(bit).collect::<Result<Value, Apart>>() {
                values.insert(v);
            }
            if values.len() > MAX_VALUES {
                return None;
            }
        }
        Some(Fact {
            flops,
            values: values.into_iter().collect(),
        })
    }
}

fn or<L: Logic>(g: &mut L, a: &L::V, b: &L::V) -> L::V {
    let (a, b) = (g.not(a), g.not(b));
    let none = g.and(&a, &b);
    g.not(&none)
}

impl Candidate {
    /// The fact about the flops that stand for the register bits. A bit that is a constant leaves the
    /// values that have it, and a bit without an entry leaves the fact about the others. `None` when that
    /// says nothing.
    pub(super) fn on_flops(&self, map: &RegisterMap) -> Option<Fact> {
        let to: Vec<Option<Lit>> = { self.bits.iter() }
            .map(|(k, not)| map.entry(*k).map(|e| if *not { !e.to } else { e.to }))
            .collect();
        let flops: BTreeSet<u32> = { to.iter().flatten() }
            .filter(|l| !l.is_const())
            .map(|l| l.var())
            .collect();
        let flops: Vec<u32> = flops.into_iter().collect();
        let value = |v: &Value| -> Option<Value> {
            let mut out = vec![None; flops.len()];
            for (l, x) in to.iter().zip(v) {
                let (Some(l), Some(x)) = (l, x) else { continue };
                if l.is_const() {
                    if *x != (*l == Lit::TRUE) {
                        return None;
                    }
                } else if let Ok(at) = flops.binary_search(&l.var()) {
                    out[at] = meet(out[at], Some(*x != l.is_negated())).ok()?;
                }
            }
            Some(out)
        };
        let values = self.values.iter().filter_map(value).collect();
        Some(Fact::new(flops, values)).filter(Fact::says_something)
    }
}

/// The facts of `all`, by position, that the logic of `points` reads, and those that the next values of
/// their flops read in turn, with `rest` those in a step without the edge of the one clock too.
pub(super) fn select<'a>(
    step: &Step,
    map: &RegisterMap,
    points: impl Iterator<Item = &'a Point>,
    (all, rest): (&[Fact], bool),
) -> Vec<usize> {
    let mut of: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (f, k) in all.iter().zip(0..) {
        for v in &f.flops {
            of.entry(*v).or_default().push(k);
        }
    }
    let mut taken = vec![false; all.len()];
    let mut seen = vec![false; step.aig.num_vars() as usize + 1];
    let mut stack: Vec<u32> = points.flat_map(Point::lits).map(Lit::var).collect();
    while let Some(v) = stack.pop() {
        if std::mem::replace(&mut seen[v as usize], true) {
            continue;
        }
        if let Some(Node::And(a, b)) = step.aig.node(v) {
            stack.extend([a.var(), b.var()]);
            continue;
        }
        let v = map.stands_for(v).map_or(v, Lit::var);
        for k in of.get(&v).into_iter().flatten() {
            if !std::mem::replace(&mut taken[*k], true) {
                let next = all[*k].flops.iter().filter_map(|v| step.next_of(*v));
                stack.extend(next.map(Lit::var));
                let others = all[*k].flops.iter().filter(|_| rest);
                let others = others.filter_map(|v| step.rest_of(*v));
                stack.extend(others.map(Lit::var));
            }
        }
    }
    (0..all.len()).filter(|k| taken[*k]).collect()
}

/// A fact with the positions of those that it was joined from.
#[derive(Clone, Debug)]
pub(super) struct Joined {
    pub(super) fact: Fact,
    pub(super) parts: Vec<usize>,
}

/// The facts `which` of `all`, so that a flop is in one at most. One that has no value in common with the
/// others is left out, and so is one that makes too many.
pub(super) fn join(all: &[Fact], which: &[usize]) -> Vec<Joined> {
    let mut out: Vec<Option<Joined>> = Vec::new();
    let mut at: BTreeMap<u32, usize> = BTreeMap::new();
    for k in which {
        let near: BTreeSet<usize> = { all[*k].flops.iter() }
            .filter_map(|v| at.get(v))
            .copied()
            .collect();
        let mut new = Joined {
            fact: all[*k].clone(),
            parts: vec![*k],
        };
        let fits = near.iter().all(|n| {
            let Some(old) = &out[*n] else { return true };
            let Some(both) = new.fact.and(&old.fact).filter(|f| !f.values.is_empty()) else {
                return false;
            };
            new.fact = both;
            new.parts.extend(&old.parts);
            true
        });
        if !fits {
            continue;
        }
        for n in near {
            out[n] = None;
        }
        for v in &new.fact.flops {
            at.insert(*v, out.len());
        }
        new.parts.sort_unstable();
        out.push(Some(new));
    }
    out.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(flops: &[u32], values: &[&str]) -> Fact {
        let bit = |c: char| match c {
            '0' => Some(false),
            '1' => Some(true),
            _ => None,
        };
        let values = values.iter().map(|v| v.chars().map(bit).collect());
        Fact::new(flops.to_vec(), values.collect())
    }

    /// Over all states of four flops: a joined fact allows what all of its parts allow, no flop is in
    /// two, and only a fact without a value in common is left out.
    #[test]
    fn joined_facts_allow_what_all_of_them_allow() {
        let all = [
            fact(&[1, 2], &["00", "01", "10"]),
            fact(&[3, 4], &["0-", "11"]),
            fact(&[2, 3], &["01", "10"]),
            fact(&[4], &["1"]),
            fact(&[1, 2, 3, 4], &["0111"]),
        ];
        let sees = |f: &Fact, s: u32| {
            let of: Vec<bool> = f.flops.iter().map(|v| s >> (v - 1) & 1 == 1).collect();
            f.has(&of)
        };
        for set in 0u32..32 {
            let which: Vec<usize> = (0..5).filter(|k| set >> k & 1 == 1).collect();
            let joined = join(&all, &which);
            let parts: BTreeSet<usize> = joined.iter().flat_map(|j| &j.parts).copied().collect();
            let flops: Vec<u32> = joined.iter().flat_map(|j| &j.fact.flops).copied().collect();
            let one: BTreeSet<u32> = flops.iter().copied().collect();
            assert_eq!(one.len(), flops.len(), "{joined:?}");
            for s in 0..16 {
                let want = parts.iter().all(|k| sees(&all[*k], s));
                assert_eq!(joined.iter().all(|j| sees(&j.fact, s)), want, "{set:b} {s}");
            }
            // 0111 has another value of 2 and 3 than 01 and 10.
            let left = set & 0b10100 == 0b10100;
            assert_eq!(parts.len(), which.len() - usize::from(left), "{set:b}");
        }
    }

    #[test]
    fn a_fact_that_allows_everything_or_nothing_is_none() {
        assert!(!fact(&[1], &["0", "1"]).says_something());
        assert!(!fact(&[1, 2], &["11", "--"]).says_something());
        assert!(!fact(&[1, 2], &[]).says_something());
        assert!(!fact(&[], &[""]).says_something());
        assert!(fact(&[1, 2], &["11", "0-"]).says_something());
        assert!(!fact(&[1, 2], &["11", "00", "01", "10"]).says_something());
    }

    /// Each fact of a module is there once for each instance, on the registers of that instance: the leaf
    /// of `hier_facts` has two.
    #[test]
    fn a_fact_lands_on_the_registers_of_every_instance() {
        use sc_equiv_model::ir::{Edge, Level};
        use sc_equiv_model::miter::MiterSpec;
        use sc_equiv_model::rules::Rules;
        use sc_equiv_model::seq::ClockSpec;
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let ast = format!("{dir}/../sc-equiv-rtl/tests/ast/hier_facts.json");
        let (ast, _) = sc_equiv_rtl::json::read(&std::fs::read(ast).unwrap()).unwrap();
        let (rules, opts) = (Rules::exact(), sc_equiv_rtl::map::MapOptions::default());
        let mapped = sc_equiv_rtl::map::map_proposing(&ast, "hier_facts", None, &rules, &opts);
        let (gold, _, facts) = mapped.unwrap();
        let spec = MiterSpec {
            clock: ClockSpec::One {
                port: "clk".to_owned(),
                edge: Edge::Pos,
            },
            resets: vec![("rst".to_owned(), Level::High)],
            reset_steps: 1,
            start_pairs: vec![],
            constants: vec![],
            ignored_outputs: vec![],
            clock_pairs: None,
        };
        let none = BTreeSet::new();
        let step = sc_equiv_model::step::one_step(&gold, &gold, &spec, &rules, &none).unwrap();
        let (all, left) = candidates(&step, &facts);
        let show = |c: &Candidate| {
            let name = |b: &(usize, bool)| {
                let name = super::super::report::name_of(&step, step.gold[b.0].latch.var());
                format!("{}{name}", if b.1 { "!" } else { "" })
            };
            let names: Vec<String> = c.bits.iter().map(name).collect();
            let bit = |b: &Option<bool>| b.map_or('-', |b| if b { '1' } else { '0' });
            let values = c
                .values
                .iter()
                .map(|v| v.iter().map(bit).collect::<String>());
            format!(
                "{}: {}",
                names.join(" "),
                values.collect::<Vec<_>>().join(" ")
            )
        };
        let got: Vec<String> = all.iter().map(show).collect();
        let of_three = "100 010 001";
        let st = "gold.p_q[4:0].st[0] gold.p_q[4:0].st[1] gold.p_q[4:0].st[2]";
        assert_eq!(
            got,
            [
                &format!("{st}: {of_three}"),
                &format!("{st}: 100 010"),
                &format!("gold.e0_q !gold.e1_q gold.e2_q: {of_three}"),
                "gold.e2_q: 1",
                "gold.u0.s[0] gold.u0.s[1]: 00 10 01",
                "gold.u1.s[0] gold.u1.s[1]: 00 10 01",
            ]
        );
        assert_eq!(left, 0);
    }
}
