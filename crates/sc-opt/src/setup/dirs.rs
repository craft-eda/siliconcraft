//! The no-flip rule: an instance changes its size in one direction only within a cycle of a command.

use std::collections::BTreeMap;

use sc_core::id::InstId;

/// The direction of a size change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dir {
    /// To a larger cell.
    Up,
    /// To a smaller cell.
    Down,
}

/// The direction in which each instance was resized so far in the cycle. A candidate in the
/// other direction is not proposed, so an up-down-up cycle cannot occur. The caller records the
/// moves it keeps; candidate generation only reads.
#[derive(Clone, Debug, Default)]
pub struct Dirs {
    seen: BTreeMap<InstId, Dir>,
}

impl Dirs {
    /// No instance resized yet.
    #[must_use]
    pub fn new() -> Dirs {
        Dirs::default()
    }

    /// Whether `inst` may change its size in direction `dir`: it has not gone the other way.
    #[must_use]
    pub fn allows(&self, inst: InstId, dir: Dir) -> bool {
        self.seen.get(&inst).is_none_or(|&d| d == dir)
    }

    /// Records a kept resize of `inst` in direction `dir`.
    pub fn record(&mut self, inst: InstId, dir: Dir) {
        self.seen.entry(inst).or_insert(dir);
    }
}
