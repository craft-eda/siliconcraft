//! Structural hashing of the two circuits of a check in one table: a gate whose kind and
//! fanins (each read through its replacement, [`Encoder::canon_of`]) are those of a gate
//! seen before is that gate, without a solver call: one-level structural hashing as FRAIG
//! construction does it before its functional check (Mishchenko et al. 2005, section 2.3 and
//! figure 4). The fanins are normalised first: the two fanins of an AND or XOR
//! are sorted, the complements of the fanins of an XOR move to its output, and the one-level
//! identities `x & x = x`, `x & !x = 0`, `x & 0 = 0`, `x & 1 = x`, `x ^ x = 0`, `x ^ !x = 1`
//! and `x ^ 0 = x` give a literal at once.
//!
//! A gate is hashed after its fanins have their final replacement in the pass that visits
//! it (both sweeps go in topological order), so a merge proved by SAT re-hashes the gates
//! above it: equal structure on top of a merged node merges without SAT.
//!
//! Every hit is an identity of Boolean algebra over literals that are already proved equal
//! (or paired), so a merge made here is as exact as one proved by the solver.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

use std::collections::BTreeMap;

use sc_bit::{BitIr, Lit, NodeId, NodeKind};

use crate::cnf::{Encoder, Side, SideLit};

/// The normalised kind and fanins of a gate: AND (0) or XOR (1), and the two fanins sorted.
type Key = (u8, SideLit, SideLit);

/// The table of the gates of both circuits by their normalised fanins.
#[derive(Debug, Default)]
pub struct Strash {
    table: BTreeMap<Key, SideLit>,
}

/// What hashing tells about a gate.
enum Shape {
    /// The gate is this literal by a one-level identity.
    Same(SideLit),
    /// The gate is its key, complemented when the flag is set.
    Key(Key, bool),
}

/// The constant 0.
const FALSE: SideLit = SideLit {
    side: Side::A,
    lit: Lit::FALSE,
};

fn is_const(x: SideLit) -> bool {
    x.side == Side::A && x.lit.node().raw() == 0
}

fn shape(kind: NodeKind, x: SideLit, y: SideLit) -> Shape {
    let (x, y) = if x <= y { (x, y) } else { (y, x) };
    if kind == NodeKind::Xor {
        let c = x.lit.is_compl() != y.lit.is_compl();
        let (x, y) = (x.positive(), y.positive());
        if x == y {
            return Shape::Same(FALSE.complement(c));
        }
        if is_const(x) {
            return Shape::Same(y.complement(c));
        }
        if is_const(y) {
            return Shape::Same(x.complement(c));
        }
        let (x, y) = if x <= y { (x, y) } else { (y, x) };
        return Shape::Key((1, x, y), c);
    }
    for (p, q) in [(x, y), (y, x)] {
        if is_const(p) {
            // 0 & q = 0 and 1 & q = q.
            return Shape::Same(if p.lit.is_compl() { q } else { FALSE });
        }
    }
    if x == y {
        return Shape::Same(x);
    }
    if x == y.complement(true) {
        return Shape::Same(FALSE);
    }
    Shape::Key((0, x, y), false)
}

impl Strash {
    /// An empty table.
    #[must_use]
    pub fn new() -> Strash {
        Strash::default()
    }

    /// Hashes gate `n` of `side`, which is not replaced: the literal of another node that it
    /// equals by its structure, or `None`, and then the gate is entered in the table (unless
    /// an equal gate is there already). The literal it gives is not replaced itself.
    pub fn find(
        &mut self,
        (ira, irb): (&BitIr, &BitIr),
        enc: &Encoder,
        side: Side,
        n: NodeId,
    ) -> Option<SideLit> {
        let ir = if side == Side::A { ira } else { irb };
        let kind = ir.node_kind(n);
        if !matches!(kind, NodeKind::And | NodeKind::Xor) {
            return None;
        }
        let [f, g] = ir.fanins(n);
        let me = SideLit {
            side,
            lit: Lit::new(n, false),
        };
        let found = match shape(kind, enc.canon_of(side, f), enc.canon_of(side, g)) {
            Shape::Same(l) => l,
            Shape::Key(key, c) => {
                let Some(&l) = self.table.get(&key) else {
                    self.table.insert(key, me.complement(c));
                    return None;
                };
                // An entry may have been replaced since it was entered: it stands for its
                // replacement.
                enc.canon_of(l.side, l.lit).complement(c)
            }
        };
        (found.positive() != me).then_some(found)
    }

    /// The number of gates in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// Whether the table is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }
}
