//! The name tables the miter fills and the search reads.
//!
//! [`NameTable`] says which declared register bit each latch is. [`RailMap`] says which literal
//! holds the x rail of each gold value literal. Both are plain tables: a wrong entry costs the
//! search a lemma and never a proof, because the certificate is checked on the AIG alone.

use std::collections::{BTreeMap, BTreeSet};

use crate::aig::{LatchId, Lit};

/// Which side of the miter a latch belongs to.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Side {
    /// The golden model (RTL).
    Gold,
    /// The implementation under check.
    Impl,
}

impl Side {
    /// The word for the side in names and files: `gold` or `impl`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Side::Gold => "gold",
            Side::Impl => "impl",
        }
    }
}

/// The declared bit behind each latch: its side and its absolute declared bit name, such as
/// `top.u0.q[7]`.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct NameTable {
    names: BTreeMap<LatchId, (Side, String)>,
    /// The name of the bit in the packed vector of its register, for a register of a packed
    /// struct type whose name is the member path (`u0.s_q[6]` for `u0.s_q[31:0].cause[6]`).
    flat: BTreeMap<LatchId, String>,
    /// Latches whose name is the name of the complement of the stored value (a flop that is
    /// read through its inverted output).
    inverted: BTreeSet<LatchId>,
}

impl NameTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> NameTable {
        NameTable::default()
    }

    /// Names a latch. Returns the earlier entry if the latch had one.
    pub fn insert(
        &mut self,
        latch: LatchId,
        side: Side,
        name: impl Into<String>,
    ) -> Option<(Side, String)> {
        self.names.insert(latch, (side, name.into()))
    }

    /// The side and name of a latch.
    #[must_use]
    pub fn get(&self, latch: LatchId) -> Option<(Side, &str)> {
        self.names.get(&latch).map(|(s, n)| (*s, n.as_str()))
    }

    /// Gives a latch the name of its bit in the packed vector of its register (see the
    /// field). Returns the earlier one if the latch had one.
    pub fn insert_flat(&mut self, latch: LatchId, name: impl Into<String>) -> Option<String> {
        self.flat.insert(latch, name.into())
    }

    /// The name of the bit of `latch` in the packed vector of its register, when it has one.
    #[must_use]
    pub fn flat(&self, latch: LatchId) -> Option<&str> {
        self.flat.get(&latch).map(String::as_str)
    }

    /// The entries in latch creation order.
    pub fn iter(&self) -> impl Iterator<Item = (LatchId, Side, &str)> {
        self.names.iter().map(|(l, (s, n))| (*l, *s, n.as_str()))
    }

    /// The number of named latches.
    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// Says that the name of `latch` is the name of the complement of its stored value.
    pub fn mark_inverted(&mut self, latch: LatchId) {
        self.inverted.insert(latch);
    }

    /// Whether the name of `latch` is the name of the complement of its stored value.
    #[must_use]
    pub fn is_inverted(&self, latch: LatchId) -> bool {
        self.inverted.contains(&latch)
    }

    /// Whether no latch is named.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// The x literal of each gold value literal (a latch or a gate). The key is the positive
/// literal: the x rail of a bit does not depend on the polarity it is read in.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct RailMap {
    x: BTreeMap<Lit, Lit>,
}

impl RailMap {
    /// An empty map.
    #[must_use]
    pub fn new() -> RailMap {
        RailMap::default()
    }

    /// Records the x literal of a gold value literal. A negated `value` is stored by its
    /// variable. Returns the earlier entry if there was one.
    pub fn insert(&mut self, value: Lit, x: Lit) -> Option<Lit> {
        self.x.insert(value.positive(), x)
    }

    /// The x literal of a gold value literal, read in either polarity.
    #[must_use]
    pub fn get(&self, value: Lit) -> Option<Lit> {
        self.x.get(&value.positive()).copied()
    }

    /// The entries in literal order.
    pub fn iter(&self) -> impl Iterator<Item = (Lit, Lit)> + '_ {
        self.x.iter().map(|(v, x)| (*v, *x))
    }

    /// The number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.x.len()
    }

    /// Whether the map is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.x.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aig::{AigBuilder, Init};

    #[test]
    fn name_table_keeps_latch_order() {
        let mut b = AigBuilder::new();
        let a = b.latch("a", Init::Zero);
        let c = b.latch("c", Init::Zero);
        let mut t = NameTable::new();
        assert!(t.is_empty());
        assert_eq!(t.insert(c, Side::Impl, "top.u0.q[7]"), None);
        assert_eq!(t.insert(a, Side::Gold, "top.q[0]"), None);
        assert_eq!(t.get(c), Some((Side::Impl, "top.u0.q[7]")));
        let order: Vec<_> = t.iter().map(|(l, s, n)| (l, s, n.to_owned())).collect();
        assert_eq!(
            order,
            vec![
                (a, Side::Gold, "top.q[0]".to_owned()),
                (c, Side::Impl, "top.u0.q[7]".to_owned()),
            ]
        );
        assert_eq!(
            t.insert(a, Side::Impl, "other"),
            Some((Side::Gold, "top.q[0]".to_owned()))
        );
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn rail_map_ignores_polarity() {
        let mut m = RailMap::new();
        let v = Lit::new(3, false);
        let x = Lit::new(9, true);
        assert_eq!(m.insert(!v, x), None);
        assert_eq!(m.get(v), Some(x));
        assert_eq!(m.get(!v), Some(x));
        assert_eq!(m.get(Lit::new(4, false)), None);
        assert_eq!(m.len(), 1);
        assert_eq!(m.iter().collect::<Vec<_>>(), vec![(v, x)]);
    }
}
