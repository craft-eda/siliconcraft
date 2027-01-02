//! Dirty seeding: where the next round looks after this one.
//!
//! After a round the dirty nodes are:
//!
//! - (a) the nodes that are new, and every reader that was rewired (a reader one of whose fanins
//!   moved to another literal; the readers of a replaced root, also when the replacement is an
//!   existing node and nothing is new), with their transitive fanout up to `k` levels;
//! - (d) for every node `L` whose reference count fell in the round, its remaining readers and
//!   their fanout up to `k` levels. A remaining reader `R` of `L` may now hold `L` in its
//!   MFFC (it lost a co-reader), so a root `S` above `R` whose cut covers `L` may now gain; `S`
//!   lies in the fanout of `R`, never in the fanin of `L`.
//!
//! The sites whose window lost a claim conflict are added by the engine (rule (c)).

use std::collections::BTreeSet;

/// What the splices of a round changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edits {
    /// The nodes the splices made.
    pub new: Vec<u32>,
    /// The readers one of whose fanins moved to another literal.
    pub rewired: Vec<u32>,
    /// The nodes whose reference count fell.
    pub fell: Vec<u32>,
}

impl Edits {
    /// Appends the edits of `other`.
    pub fn extend(&mut self, other: &Edits) {
        self.new.extend_from_slice(&other.new);
        self.rewired.extend_from_slice(&other.rewired);
        self.fell.extend_from_slice(&other.fell);
    }
}

/// The dirty nodes of `edits`, ascending: rules (a) and (d). `readers(n, out)` pushes the live
/// readers of `n` now, and `levels` is `k`. The cost is the edits times the fanout within `k`
/// levels, not the size of the design.
#[must_use]
pub fn dirty_nodes(
    edits: &Edits,
    levels: u32,
    readers: &mut impl FnMut(u32, &mut Vec<u32>),
) -> Vec<u32> {
    let mut start: BTreeSet<u32> = BTreeSet::new();
    start.extend(edits.new.iter().copied());
    start.extend(edits.rewired.iter().copied());
    let mut buf = Vec::new();
    for &l in &edits.fell {
        buf.clear();
        readers(l, &mut buf);
        start.extend(buf.iter().copied());
    }
    let mut seen: BTreeSet<u32> = start.clone();
    let mut frontier: Vec<u32> = start.into_iter().collect();
    for _ in 0..levels {
        let mut next = Vec::new();
        for &n in &frontier {
            buf.clear();
            readers(n, &mut buf);
            for &r in &buf {
                if seen.insert(r) {
                    next.push(r);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    seen.into_iter().collect()
}
