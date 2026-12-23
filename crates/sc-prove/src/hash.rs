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
