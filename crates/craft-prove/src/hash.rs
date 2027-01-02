//! Structural hashing of the gates of a cone in one table: a gate whose kind and fanins (each
//! read through its replacement, [`Encoder::canon`]) are those of a gate seen before is that
//! gate, without a solver call: one-level structural hashing as FRAIG construction does it
//! before its functional check (Mishchenko et al. 2005, section 2.3 and figure 4). The fanins
//! are normalised first: the two fanins of an AND or XOR are sorted, the complements of the
//! fanins of an XOR move to its output, and the one-level identities `x & x = x`, `x & !x = 0`,
//! `x & 0 = 0`, `x & 1 = x`, `x ^ x = 0`, `x ^ !x = 1` and `x ^ 0 = x` give a literal at once.
//!
//! A gate is hashed after its fanins have their final replacement in the pass that visits
//! it (both sweeps go in topological order), so a merge proved by SAT re-hashes the gates
//! above it: equal structure on top of a merged node merges without SAT.
//!
//! Every hit is an identity of Boolean algebra over literals that are already proved equal, so
//! a merge made here is as exact as one proved by the solver.

use std::collections::BTreeMap;

use crate::cnf::Encoder;
use crate::cone::{Cone, Lit};

/// The normalised kind and fanins of a gate: whether it is an XOR, and the two fanins sorted.
pub(crate) type Key = (bool, Lit, Lit);

/// The table of the gates of a cone by their normalised fanins.
#[derive(Clone, Debug, Default)]
pub(crate) struct Strash {
    table: BTreeMap<Key, Lit>,
}

/// What hashing tells about a gate.
pub(crate) enum Shape {
    /// The gate is this literal by a one-level identity.
    Same(Lit),
    /// The gate is its key, complemented when the flag is set.
    Key(Key, bool),
}

/// The shape of the AND or XOR of two literals that are not replaced.
pub(crate) fn shape(xor: bool, x: Lit, y: Lit) -> Shape {
    // Sorted by node, so a constant is `x`.
    let (x, y) = if x <= y { (x, y) } else { (y, x) };
    if xor {
        let c = x.is_compl() != y.is_compl();
        let (x, y) = (x.positive(), y.positive());
        if x == y {
            return Shape::Same(Lit::FALSE.flip(c));
        }
        if x == Lit::FALSE {
            return Shape::Same(y.flip(c));
        }
        return Shape::Key((true, x, y), c);
    }
    if x == Lit::FALSE || x == !y {
        return Shape::Same(Lit::FALSE);
    }
    if x == Lit::TRUE || x == y {
        return Shape::Same(y);
    }
    Shape::Key((false, x, y), false)
}

impl Strash {
    /// Hashes gate `n`, which is not replaced: the literal of another node that it equals by its
    /// structure and the gate that has it (0 for an identity), or `None`, and then the gate is entered in the table (unless an equal gate is
    /// there already). The literal it gives is not replaced itself.
    pub(crate) fn find(&mut self, cone: &Cone, enc: &Encoder, n: u32) -> Option<(Lit, u32)> {
        if !cone.is_gate(n) {
            return None;
        }
        let [f, g] = cone.fanins(n);
        let me = Lit::new(n, false);
        let found = match shape(cone.is_xor(n), enc.canon(f), enc.canon(g)) {
            Shape::Same(l) => (l, 0),
            Shape::Key(key, c) => {
                let Some(&l) = self.table.get(&key) else {
                    self.table.insert(key, me.flip(c));
                    return None;
                };
                // An entry may have been replaced since it was entered: it stands for its
                // replacement.
                (enc.canon(l).flip(c), l.node())
            }
        };
        (found.0.positive() != me).then_some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value of a literal over the nodes 1 (bit 0) and 2 (bit 1) of `v`; node 0 is 0.
    fn value(l: Lit, v: u32) -> bool {
        let node = match l.node() {
            0 => false,
            n => v >> (n - 1) & 1 == 1,
        };
        node != l.is_compl()
    }

    /// The literal of an identity, or `None` for a gate that stays one.
    fn same(xor: bool, x: Lit, y: Lit) -> Option<Lit> {
        match shape(xor, x, y) {
            Shape::Same(l) => Some(l),
            Shape::Key(..) => None,
        }
    }

    #[test]
    fn a_gate_of_equal_opposite_or_constant_fanins_is_a_literal() {
        let q = Lit::new(1, false);
        for x in [q, !q] {
            assert_eq!(same(false, x, x), Some(x), "x & x");
            assert_eq!(same(false, x, !x), Some(Lit::FALSE), "x & !x");
            assert_eq!(same(true, x, x), Some(Lit::FALSE), "x ^ x");
            assert_eq!(same(true, x, !x), Some(Lit::TRUE), "x ^ !x");
            // The constant is taken on either side.
            for (a, b) in [(Lit::TRUE, x), (x, Lit::TRUE)] {
                assert_eq!(same(false, a, b), Some(x), "1 & x");
                assert_eq!(same(true, a, b), Some(!x), "1 ^ x");
            }
            for (a, b) in [(Lit::FALSE, x), (x, Lit::FALSE)] {
                assert_eq!(same(false, a, b), Some(Lit::FALSE), "0 & x");
                assert_eq!(same(true, a, b), Some(x), "0 ^ x");
            }
        }
    }

    #[test]
    fn a_shape_has_the_function_of_its_gate_and_one_key_for_each_order() {
        let lits: Vec<Lit> = (0..3)
            .flat_map(|n| [Lit::new(n, false), Lit::new(n, true)])
            .collect();
        for xor in [false, true] {
            for &x in &lits {
                for &y in &lits {
                    let gate = |a: bool, b: bool| if xor { a != b } else { a && b };
                    for v in 0..4 {
                        let want = gate(value(x, v), value(y, v));
                        let got = match shape(xor, x, y) {
                            Shape::Same(l) => value(l, v),
                            Shape::Key((k, a, b), c) => {
                                assert_eq!(k, xor);
                                gate(value(a, v), value(b, v)) != c
                            }
                        };
                        assert_eq!(got, want, "xor {xor}, {x:?}, {y:?}, values {v:02b}");
                    }
                    if let (Shape::Key(k, c), Shape::Key(l, d)) =
                        (shape(xor, x, y), shape(xor, y, x))
                    {
                        assert_eq!((k, c), (l, d), "xor {xor}, {x:?}, {y:?}");
                    }
                }
            }
        }
        // The complements of the fanins of an XOR are in its output, so all four are one key.
        let (p, q) = (Lit::new(1, false), Lit::new(2, false));
        for (x, y, c) in [(p, q, false), (!p, q, true), (p, !q, true), (!p, !q, false)] {
            assert!(matches!(shape(true, x, y), Shape::Key(k, d) if k == (true, p, q) && d == c));
        }
    }
}
