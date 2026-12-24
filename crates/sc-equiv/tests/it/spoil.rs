//! Seeded errors in a certificate of the engine `cones`.

#![allow(clippy::unwrap_used, reason = "test code: one list of errors")]

use sc_equiv::cert::checker::cones::file::{
    Certificate, Choices, Entry, Fact, Linear, Rule, Section, Step,
};
use sc_equiv::cert::checker::cones::logic::Name;

/// Puts one error into `cert`, and tells what it is. `None` when the place that was drawn has nothing
/// to spoil. `below(n)` draws a number below `n`.
pub fn spoil(below: &mut dyn FnMut(usize) -> usize, cert: &mut Certificate) -> Option<String> {
    let small = |n: usize| u32::try_from(n).unwrap();
    if !cert.facts.is_empty() && below(3) == 0 {
        return in_facts(below, cert);
    }
    if below(8) == 0 {
        return Some(in_flops(below, cert));
    }
    if below(4) == 0 {
        let k = pick(below, cert.map.len())?;
        // The latches of the netlist follow those of gold.
        let latch = small(cert.map.len() + below(4));
        let e = match (below(5), cert.map[k]) {
            (0, Some(Entry::Latch(l, i))) => Some(Entry::Latch(l, !i)),
            (0, Some(Entry::Constant(v))) => Some(Entry::Constant(!v)),
            (1, _) => None,
            (2, _) => Some(Entry::Constant(below(2) == 1)),
            _ => Some(Entry::Latch(latch, below(3) == 0)),
        };
        cert.map[k] = e;
        return Some(format!("entry {k} is {e:?}"));
    }
    if below(20) == 0 {
        let k = pick(below, cert.sections.len())?;
        cert.sections.remove(k);
        return Some(format!("section {k} is dropped"));
    }
    if below(20) == 0 {
        let k = pick(below, cert.sections.len())?;
        cert.sections[k].reset_step = [None, Some(0), Some(1)][below(3)];
        return Some(format!("section {k} is about another step"));
    }
    if !cert.choices.leaves.is_empty() && !cert.flops.is_empty() && below(4) == 0 {
        let (l, k) = (below(cert.choices.leaves.len()), below(cert.flops.len()));
        let flop = cert.flops[k].0;
        cert.choices.leaves[l] = Name::State(flop);
        return Some(format!(
            "leaf {l} of the choices is flop {flop}, which has an entry"
        ));
    }
    if !cert.choices.bits.is_empty() && below(3) == 0 {
        return in_choices(below, &mut cert.choices);
    }
    if below(20) == 0 {
        let k = pick(below, cert.sections.len())?;
        cert.sections[k].chosen ^= true;
        return Some(format!("section {k} is about the other kind of claim"));
    }
    let k = pick(below, cert.sections.len())?;
    if below(2) == 0 {
        in_steps(below, &mut cert.sections[k])
    } else {
        in_entries(below, &mut cert.sections[k])
    }
}

/// A fact about one to three flops with random values.
pub fn random_fact(below: &mut dyn FnMut(usize) -> usize, cert: &Certificate) -> Fact {
    let bits = 1 + below(3);
    let flops = (0..bits).map(|_| u32::try_from(cert.map.len() + below(5)).unwrap());
    let flops = flops.collect();
    let mut value = |_| [Some(false), Some(true), Some(false), Some(true), None][below(5)];
    let values = (0..1 << bits).map(|_| (0..bits).map(&mut value).collect());
    Fact {
        flops,
        values: values.take(1 + (bits - 1) * 2).collect(),
    }
}

/// An error in the facts.
fn in_facts(below: &mut dyn FnMut(usize) -> usize, cert: &mut Certificate) -> Option<String> {
    let k = pick(below, cert.facts.len())?;
    let small = |n: usize| u32::try_from(n).unwrap();
    let other = small(cert.map.len() + below(5));
    if below(6) == 0 {
        let n = pick(below, cert.sections.len())?;
        cert.sections[n].facts ^= true;
        return Some(format!("section {n} is about other states"));
    }
    if below(8) == 0 {
        let mut f = random_fact(below, cert);
        std::mem::swap(&mut cert.facts[k], &mut f);
        return Some(format!("fact {k} is {:?}", cert.facts[k]));
    }
    // An entry that names a flop of a fact, or a flop of a fact with one.
    if below(8) == 0 {
        let f = &cert.facts[k].flops;
        let to = f[below(f.len())];
        let (l, to) = if below(3) == 0 {
            (to, other)
        } else {
            (other, to)
        };
        cert.flops.retain(|f| f.0 != l);
        cert.flops.push((l, Entry::Latch(to, below(3) == 0)));
        return Some(format!("flop {l} has the entry {to}"));
    }
    // A value of an undefined bit reads a flop of the fact.
    if !cert.choices.leaves.is_empty() && below(4) == 0 {
        let f = &cert.facts[k].flops;
        let (l, to) = (below(cert.choices.leaves.len()), f[below(f.len())]);
        cert.choices.leaves[l] = Name::State(to);
        return Some(format!("leaf {l} of the choices is flop {to} of a fact"));
    }
    let f = &mut cert.facts[k];
    let (v, b) = (pick(below, f.values.len())?, pick(below, f.flops.len())?);
    Some(match below(8) {
        0 => {
            cert.facts.remove(k);
            format!("fact {k} is dropped")
        }
        1 | 2 => {
            f.values.remove(v);
            format!("fact {k} has no value {v}")
        }
        3 => {
            let mut new = f.values[v].clone();
            new[b] = new[b].map(|x| !x);
            f.values.push(new);
            format!("fact {k} has another value")
        }
        4 => {
            f.values[v][b] = f.values[v][b].map(|x| !x);
            format!("value {v} of fact {k} is another one")
        }
        5 => {
            f.values[v][b] = None;
            format!("value {v} of fact {k} has any bit {b}")
        }
        6 => {
            f.flops[b] = other;
            format!("bit {b} of fact {k} is flop {other}")
        }
        _ => {
            f.values.swap(0, v);
            format!("fact {k} has another first value")
        }
    })
}

/// An error in the values of the undefined bits.
fn in_choices(below: &mut dyn FnMut(usize) -> usize, c: &mut Choices) -> Option<String> {
    let small = |n: usize| u32::try_from(n).unwrap();
    let nodes = 1 + c.leaves.len() + c.gates.len();
    let k = pick(below, c.bits.len())?;
    let input = small(below(12));
    Some(match below(7) {
        0 => {
            c.bits[k].1 ^= 1;
            format!("value {k} is the complement")
        }
        1 => {
            c.bits[k].1 = small(below(2 * nodes));
            format!("value {k} is another literal")
        }
        2 => {
            // Nearly always a real input: a value for one makes a claim too weak.
            c.bits[k].0 = input;
            format!("value {k} is for input {input}")
        }
        3 => {
            c.bits.push((input, small(below(2 * nodes))));
            format!("a value for input {input} is new")
        }
        4 => {
            let value = c.bits[k].1;
            c.bits.push((c.bits[k].0, value ^ 1));
            format!("value {k} is there twice")
        }
        5 => {
            let l = pick(below, c.leaves.len())?;
            c.leaves[l] = [
                Name::State(input),
                Name::Input(input, 0),
                Name::Start(input),
                Name::Free(input, 0),
            ][below(4)];
            format!("leaf {l} of the choices is another variable")
        }
        _ => {
            let g = pick(below, c.gates.len())?;
            c.gates[g].0 ^= true;
            format!("gate {g} of the choices is of the other kind")
        }
    })
}

/// An error in the entries of the flops of the netlist.
fn in_flops(below: &mut dyn FnMut(usize) -> usize, cert: &mut Certificate) -> String {
    let small = |n: usize| u32::try_from(n).unwrap();
    let latch = small(cert.map.len() + below(5));
    let at = cert.flops.iter().position(|f| f.0 == latch);
    let other = small(cert.map.len() + below(5));
    match (below(4), at) {
        (0, Some(k)) => {
            cert.flops.remove(k);
            format!("flop {latch} has no entry")
        }
        (1, Some(k)) => {
            let e = &mut cert.flops[k].1;
            *e = match *e {
                Entry::Constant(v) => Entry::Constant(!v),
                Entry::Latch(l, i) => Entry::Latch(l, !i),
            };
            format!("the entry of flop {latch} is the complement")
        }
        (way, _) => {
            let e = match way {
                0 | 1 => Entry::Constant(way == 1),
                _ => Entry::Latch(other, below(2) == 0),
            };
            cert.flops.retain(|f| f.0 != latch);
            cert.flops.push((latch, e));
            // Without this most errors are only refused for the form.
            for x in cert.map.iter_mut().flatten() {
                if let Entry::Latch(l, not) = *x
                    && l == latch
                    && let Entry::Latch(o, i) = e
                {
                    *x = Entry::Latch(o, not != i);
                }
            }
            // Any function is right for an undefined bit, so the values can read the other flop.
            if let Entry::Latch(o, _) = e {
                let of = cert.choices.leaves.iter_mut();
                of.filter(|n| **n == Name::State(latch))
                    .for_each(|n| *n = Name::State(o));
            }
            format!("the entry of flop {latch} is {e:?}")
        }
    }
}

fn pick(below: &mut dyn FnMut(usize) -> usize, n: usize) -> Option<usize> {
    (n > 0).then(|| below(n))
}

/// An error in the list of the steps.
fn in_steps(below: &mut dyn FnMut(usize) -> usize, s: &mut Section) -> Option<String> {
    let small = |n: usize| u32::try_from(n).unwrap();
    let nodes = 1 + s.leaves.len() + s.gates.len();
    let steps = s.steps.len();
    let lit = |below: &mut dyn FnMut(usize) -> usize| small(below(2 * nodes));
    let rule = |below: &mut dyn FnMut(usize) -> usize, s: &Section| match below(5) {
        0 => Rule::Hash(small(below(nodes))),
        1 if !s.cuts.is_empty() => Rule::Table(small(below(s.cuts.len()))),
        2 if !s.parities.is_empty() => Rule::Parity(small(below(s.parities.len()))),
        3 if !s.words.is_empty() => Rule::Word(small(below(s.words.len()))),
        4 => Rule::Hash(0),
        _ => Rule::Sat,
    };
    Some(match below(7) {
        0 => {
            let k = pick(below, steps)?;
            s.steps.remove(k);
            format!("step {k} is dropped")
        }
        1 => {
            let k = pick(below, steps)?;
            let j = below(steps);
            s.steps.swap(j, k);
            format!("steps {j} and {k} change places")
        }
        2 => {
            let k = pick(below, steps)?;
            s.steps[k].b = lit(below);
            format!("step {k} has another literal")
        }
        3 => {
            let k = pick(below, steps)?;
            s.steps[k].a ^= 1;
            format!("step {k} is about the complement")
        }
        4 => {
            let k = pick(below, steps)?;
            s.steps[k].by = rule(below, s);
            format!("step {k} has another rule")
        }
        _ => {
            let at = below(steps + 1);
            let step = Step {
                a: lit(below),
                b: lit(below),
                by: rule(below, s),
            };
            s.steps.insert(at, step);
            format!("{step:?} is new at {at}")
        }
    })
}

/// An error in the graph or in an entry that a step names.
fn in_entries(below: &mut dyn FnMut(usize) -> usize, s: &mut Section) -> Option<String> {
    let small = |n: usize| u32::try_from(n).unwrap();
    let nodes = 1 + s.leaves.len() + s.gates.len();
    let steps = s.steps.len();
    Some(match below(7) {
        0 => {
            let k = pick(below, s.gates.len())?;
            let own = 2 * (1 + s.leaves.len() + k);
            let side = below(2);
            s.gates[k].1[side] = small(below(own));
            format!("gate {k} reads another literal")
        }
        1 => {
            let k = pick(below, s.gates.len())?;
            s.gates[k].0 ^= true;
            format!("gate {k} is of the other kind")
        }
        2 => {
            let k = pick(below, s.leaves.len())?;
            let j = small(below(8));
            s.leaves[k] = [
                Name::State(j),
                Name::Input(j, 0),
                Name::Start(j),
                Name::Free(j, 0),
            ][below(4)];
            format!("leaf {k} is another variable")
        }
        3 => {
            let k = pick(below, s.cuts.len())?;
            let c = &mut s.cuts[k];
            if below(2) == 0 {
                c.points.pop();
            } else {
                c.gates[below(2)].pop();
            }
            format!("cut {k} is short")
        }
        4 => {
            let k = pick(below, s.parities.len())?;
            let p = &mut s.parities[k];
            if below(2) == 0 {
                p.rest.pop();
            } else {
                let g = pick(below, p.gates.len())?;
                p.gates[g] = Linear::And(small(below(nodes)));
            }
            format!("parity {k} is another sum")
        }
        _ => {
            let k = pick(below, s.words.len())?;
            let w = &mut s.words[k];
            match below(4) {
                0 => {
                    w.adders.pop();
                }
                1 => w.after = small(below(steps + 2)),
                2 => {
                    let a = pick(below, w.adders.len())?;
                    let a = &mut w.adders[a];
                    a.of[below(3)] ^= 1;
                }
                _ => {
                    let a = pick(below, w.adders.len())?;
                    let a = &mut w.adders[a];
                    a.times[0] = a.times[0].wrapping_add(1);
                }
            }
            format!("word {k} is another sum")
        }
    })
}
