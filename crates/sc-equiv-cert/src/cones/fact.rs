//! The facts of a certificate: a group of flops of the netlist holds one of a few values.
//!
//! A claim that rests on the facts is made for the states in which they hold. It stays a claim for all
//! values of the leaves: the graph reads [`legal`] of a group in place of its flops. Where the group has
//! one of its values that is the group itself, so a claim proved this way holds in every state in which
//! the facts hold. Nothing rests on what [`legal`] gives for another value.

use super::file::Fact;
use super::logic::{FALSE, Graph, Lit, TRUE};

/// 1 where `bits` have one of the values of `f`.
pub(super) fn holds(graph: &mut Graph, f: &Fact, bits: &[Lit]) -> Lit {
    let mut any = FALSE;
    for value in &f.values {
        let mut all = TRUE;
        for (l, one) in bits.iter().zip(value) {
            if let Some(one) = one {
                all = graph.and(all, l ^ u32::from(!one));
            }
        }
        any = graph.or(any, all);
    }
    any
}

/// Whether the flops start at one of the values of `f`, each at a constant or at any value: one value has
/// to have the constants, and to leave the other flops open.
pub(super) fn holds_from(f: &Fact, starts: &[Option<bool>]) -> bool {
    let fits = |v: &Vec<Option<bool>>| {
        let mut bits = v.iter().zip(starts);
        bits.all(|(want, start)| want.is_none() || want == start)
    };
    f.values.iter().any(fits)
}

/// `bits` where they have one of the values of `f`, else its first value.
pub(super) fn legal(graph: &mut Graph, f: &Fact, bits: &[Lit]) -> Vec<Lit> {
    let holds = holds(graph, f, bits);
    let first = f.values.first().into_iter().flatten();
    let bits = bits.iter().zip(first);
    bits.map(|(l, one)| match one {
        Some(true) => graph.or(*l, holds ^ 1),
        _ => graph.and(*l, holds),
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::super::logic::{Kind, Name, node};
    use super::*;

    /// The value of `l` when leaf `k` has the bit `k` of `leaves`.
    fn eval(g: &Graph, l: Lit, leaves: u32) -> bool {
        let mut v = vec![false];
        for n in 1..g.logic.end() {
            let of = |l: Lit| v[node(l) as usize] != (l & 1 == 1);
            let x = match g.logic.kind(n) {
                Kind::Zero => false,
                Kind::Leaf(k) => leaves >> k & 1 == 1,
                Kind::Gate(true, [a, b]) => of(a) != of(b),
                Kind::Gate(false, [a, b]) => of(a) && of(b),
            };
            v.push(x);
        }
        v[node(l) as usize] != (l & 1 == 1)
    }

    /// A start is right only when every state that it can be is a value.
    #[test]
    fn a_start_is_a_value_whatever_the_open_flops_are() {
        let of = |k: u32| {
            let bit = |d: u32| [Some(false), Some(true), None][(k / d % 3) as usize];
            [1, 3].map(bit).to_vec()
        };
        let mut right = 0;
        for (a, b, s) in (0..9).flat_map(|a| (0..81).map(move |k| (a, k / 9, k % 9))) {
            let f = Fact {
                flops: vec![0, 1],
                values: vec![of(a), of(b)],
            };
            let fits = |v: &[Option<bool>], x: u32| {
                let mut bits = v.iter().zip(0..);
                bits.all(|(b, k)| b.is_none_or(|b| b == (x >> k & 1 == 1)))
            };
            let start = of(s);
            if holds_from(&f, &start) {
                right += 1;
                for x in (0..4).filter(|x| fits(&start, *x)) {
                    assert!(f.values.iter().any(|v| fits(v, x)), "{f:?} {start:?}");
                }
            } else if start.iter().all(Option::is_some) {
                let x = (0..4).find(|x| fits(&start, *x)).unwrap_or(4);
                assert!(!f.values.iter().any(|v| fits(v, x)), "{f:?} {start:?}");
            }
        }
        assert!(right > 100, "{right}");
    }

    /// Every set of values of three bits with 0, 1 and any: `holds` is membership, and `legal` keeps
    /// each member and gives a member for every other value.
    #[test]
    fn a_legal_group_is_itself() {
        let all: Vec<Vec<Option<bool>>> = (0..27)
            .map(|k| {
                let bit = |d: u32| [Some(false), Some(true), None][(k / d % 3) as usize];
                [1, 3, 9].map(bit).to_vec()
            })
            .collect();
        let sets = (0..27).flat_map(|a| (a..27).map(move |b| [a, b]));
        for set in sets {
            let f = Fact {
                flops: vec![0, 1, 2],
                values: set.iter().map(|k| all[*k].clone()).collect(),
            };
            let is_in = |x: u32| {
                let fits = |v: &Vec<Option<bool>>| {
                    let mut bits = v.iter().zip(0..);
                    bits.all(|(b, k)| b.is_none_or(|b| b == (x >> k & 1 == 1)))
                };
                f.values.iter().any(fits)
            };
            let mut g = Graph::new();
            let bits = [0, 1, 2].map(|k| g.leaf(Name::State(k)));
            let (h, l) = (holds(&mut g, &f, &bits), legal(&mut g, &f, &bits));
            for x in 0..8 {
                assert_eq!(eval(&g, h, x), is_in(x), "{f:?} at {x}");
                let to: u32 = (0..3).map(|k| u32::from(eval(&g, l[k], x)) << k).sum();
                assert!(is_in(to), "{f:?} at {x}");
                assert!(!is_in(x) || to == x, "{f:?} at {x}");
            }
        }
    }
}
