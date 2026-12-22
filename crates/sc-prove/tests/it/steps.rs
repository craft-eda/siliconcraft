//! The proof steps: a checker that shares no code with the engine repeats them, and every proved
//! goal must follow.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use std::collections::BTreeMap;

use sc_prove::{Cone, Goal, Lit, Outcome, Rule, Step, Verdict};

use crate::gen_cones::{all_values, fails};

/// The classes of the literals that the steps so far make equal: the parent of each node, with a
/// complement, ends at the lowest node of the class.
struct Union(Vec<Lit>);

impl Union {
    fn new(cone: &Cone) -> Union {
        let end = u32::try_from(cone.len()).unwrap();
        let own = (0..end).map(|n| Lit::new(n, false)).collect();
        Union(own)
    }

    fn find(&self, l: Lit) -> Lit {
        let mut l = l;
        loop {
            let p = self.0[l.node() as usize];
            if p.node() == l.node() {
                return l;
            }
            l = p.flip(l.is_compl());
        }
    }

    fn join(&mut self, a: Lit, b: Lit) {
        let (a, b) = (self.find(a), self.find(b));
        let (hi, lo) = if a.node() > b.node() { (a, b) } else { (b, a) };
        if hi.node() == lo.node() {
            assert_eq!(hi, lo, "a node is made equal to its complement");
        } else {
            self.0[hi.node() as usize] = lo.flip(hi.is_compl());
        }
    }
}

/// The kind and fanins of gate `n` over the classes: sorted, and the complements of an XOR moved
/// to the second entry of the pair.
fn shape(c: &Cone, u: &Union, n: u32) -> ((bool, Lit, Lit), bool) {
    let [a, b] = c.fanins(n).map(|f| u.find(f));
    let (a, b) = if a <= b { (a, b) } else { (b, a) };
    if c.is_xor(n) {
        let (p, q) = (
            a.positive().min(b.positive()),
            a.positive().max(b.positive()),
        );
        ((true, p, q), a.is_compl() ^ b.is_compl())
    } else {
        ((false, a, b), false)
    }
}

/// The literal that a shape is by the rules of a constant or an equal operand.
fn simple((xor, a, b): (bool, Lit, Lit)) -> Option<Lit> {
    if xor {
        return if a == b {
            Some(Lit::FALSE)
        } else {
            (a == Lit::FALSE).then_some(b)
        };
    }
    if a == Lit::FALSE || a == !b {
        Some(Lit::FALSE)
    } else if a == Lit::TRUE || a == b {
        Some(b)
    } else {
        None
    }
}

/// Whether the structure makes gate `a` equal to `b`: a one-level identity gives `b`, or a gate of
/// the class of `b` has the same kind and fanins. The second can hold alone for a gate that an
/// identity simplifies: a proved goal is a step but no replacement in the engine, so the engine can
/// hash two gates before it reads their fanins as one literal.
fn hashes(c: &Cone, u: &Union, a: Lit, b: Lit) -> bool {
    let (key, flip) = shape(c, u, a.node());
    let want = u.find(b).flip(a.is_compl() ^ flip);
    if simple(key).is_some_and(|l| u.find(l) == want) {
        return true;
    }
    let mut other: BTreeMap<(bool, Lit, Lit), Vec<Lit>> = BTreeMap::new();
    let end = u32::try_from(c.len()).unwrap();
    for n in (0..end).filter(|&n| c.is_gate(n) && n != a.node()) {
        let (k, f) = shape(c, u, n);
        other
            .entry(k)
            .or_default()
            .push(u.find(Lit::new(n, false)).flip(f));
    }
    other.get(&key).is_some_and(|v| v.contains(&want))
}

/// Repeats the steps of `out` over `cone` and checks every verdict against all assignments.
pub(crate) fn check(cone: &Cone, goals: &[Goal], out: &Outcome) {
    let v = all_values(cone);
    let mut u = Union::new(cone);
    let mut due: BTreeMap<usize, Vec<Goal>> = BTreeMap::new();
    for (g, d) in goals.iter().zip(&out.verdicts) {
        let truth = fails(&v, *g);
        match d {
            Verdict::Proved { steps } => {
                assert_eq!(truth, None, "{g:?} is proved and fails");
                due.entry(*steps as usize).or_default().push(*g);
            }
            Verdict::Refuted(leaves) => {
                let k = leaves
                    .iter()
                    .enumerate()
                    .fold(0, |k, (i, &x)| k | usize::from(x) << i);
                let shown = v.iter().map(|r| vec![r[k]]).collect::<Vec<_>>();
                assert!(fails(&shown, *g).is_some(), "{g:?} holds under {leaves:?}");
            }
            Verdict::Open(_) => {}
        }
    }
    for at in 0..=out.steps.len() {
        for g in due.remove(&at).unwrap_or_default() {
            let holds = match g {
                Goal::Equal(a, b) => u.find(a) == u.find(b),
                Goal::BothZero(a, b) => [a, b].iter().all(|&l| u.find(l) == Lit::FALSE),
            };
            assert!(holds, "{g:?} does not follow from the first {at} steps");
        }
        let Some(&Step { a, b, by }) = out.steps.get(at) else {
            break;
        };
        match by {
            Rule::Hash => assert!(hashes(cone, &u, a, b), "step {at}: {a:?} is not {b:?}"),
            // The checker of a real proof repeats these with its own means; here all assignments
            // decide.
            Rule::Table | Rule::Sat => {
                assert_eq!(fails(&v, Goal::Equal(a, b)), None, "step {at}: {a:?} {b:?}");
            }
        }
        u.join(a, b);
    }
    assert!(due.is_empty(), "a goal rests on steps that are not there");
}
