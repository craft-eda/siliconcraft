//! Seeded errors in a certificate of the engine `cones`.

#![allow(clippy::unwrap_used, reason = "test code: one list of errors")]

use sc_equiv::cert::checker::cones::file::{Certificate, Entry, Linear, Rule, Section, Step};
use sc_equiv::cert::checker::cones::logic::Name;

/// Puts one error into `cert`, and tells what it is. `None` when the place that was drawn has nothing
/// to spoil. `below(n)` draws a number below `n`.
pub fn spoil(below: &mut dyn FnMut(usize) -> usize, cert: &mut Certificate) -> Option<String> {
    let small = |n: usize| u32::try_from(n).unwrap();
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
    let k = pick(below, cert.sections.len())?;
    if below(2) == 0 {
        in_steps(below, &mut cert.sections[k])
    } else {
        in_entries(below, &mut cert.sections[k])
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
