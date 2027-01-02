//! The design objects the constraints mark `set_dont_touch`.
//!
//! Resolution is the timer's (`sc_timing::Timer::dont_touch`): it reads the commands in file
//! order, so a later `false` unmarks an object an earlier command marked. The set is plain data
//! on design IDs; mapping and the optimisation moves read it through `sc_opt` (`guard`), never
//! the commands.

use std::collections::BTreeSet;

use craft_core::id::{InstId, NetId};

/// The instances and nets that must stay as they are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DontTouch {
    insts: BTreeSet<InstId>,
    nets: BTreeSet<NetId>,
}

impl DontTouch {
    /// The empty set: nothing is marked.
    #[must_use]
    pub fn none() -> DontTouch {
        DontTouch::default()
    }

    /// Marks or unmarks an instance.
    pub fn set_inst(&mut self, i: InstId, value: bool) {
        if value {
            self.insts.insert(i);
        } else {
            self.insts.remove(&i);
        }
    }

    /// Marks or unmarks a net.
    pub fn set_net(&mut self, n: NetId, value: bool) {
        if value {
            self.nets.insert(n);
        } else {
            self.nets.remove(&n);
        }
    }

    /// Whether the instance is marked.
    #[must_use]
    pub fn inst(&self, i: InstId) -> bool {
        self.insts.contains(&i)
    }

    /// Whether the net is marked.
    #[must_use]
    pub fn net(&self, n: NetId) -> bool {
        self.nets.contains(&n)
    }

    /// Whether nothing is marked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.insts.is_empty() && self.nets.is_empty()
    }

    /// The marked instances, ascending.
    pub fn insts(&self) -> impl Iterator<Item = InstId> + '_ {
        self.insts.iter().copied()
    }

    /// The marked nets, ascending.
    pub fn nets(&self) -> impl Iterator<Item = NetId> + '_ {
        self.nets.iter().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_false_unmarks() {
        let mut d = DontTouch::none();
        assert!(d.is_empty());
        d.set_inst(InstId::new(3), true);
        d.set_net(NetId::new(2), true);
        assert!(d.inst(InstId::new(3)) && d.net(NetId::new(2)));
        assert!(!d.inst(InstId::new(2)) && !d.net(NetId::new(3)));
        d.set_inst(InstId::new(3), false);
        assert!(!d.inst(InstId::new(3)) && !d.is_empty());
        assert_eq!(d.nets().collect::<Vec<_>>(), [NetId::new(2)]);
    }
}
