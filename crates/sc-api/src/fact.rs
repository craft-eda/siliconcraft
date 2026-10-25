//! Design facts: what is known to hold for the design between steps.
//!
//! The vocabulary is fixed and owned by this crate. A new fact is appended to [`Fact`]
//! and gets the next bit.

use schemars::JsonSchema;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// One thing that can hold for a design.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum Fact {
    /// The design's library set names compiled libraries, so masters have sizes, pins
    /// and timing. Needed by floorplanning, placement and STA.
    Library,
    /// A gate-level netlist is loaded (Verilog, DEF or Bookshelf). Needed by every
    /// engine.
    Netlist,
    /// The SDC subset is loaded (clocks, I/O delays, loads). Needed by STA.
    Constraints,
    /// Die, rows and I/O pins exist (`floorplan.init`). Needed by placement.
    Floorplan,
    /// Every movable instance has a position (global placement). Needed by
    /// legalisation, wirelength metrics and STA wire models.
    Placed,
    /// Positions sit on rows and sites without overlap (legalisation; kept by detailed
    /// placement). Needed by detailed placement and DEF out. Broken by any move or
    /// resize; for example sizing invalidates `legal`.
    Legal,
    /// Estimated wire parasitics exist. Needed by SPEF out. Broken by any move.
    Parasitics,
}

impl Fact {
    /// Every fact, in declaration order.
    pub const ALL: [Fact; 7] = [
        Fact::Library,
        Fact::Netlist,
        Fact::Constraints,
        Fact::Floorplan,
        Fact::Placed,
        Fact::Legal,
        Fact::Parasitics,
    ];

    /// The stable bit of this fact: its position in declaration order.
    #[must_use]
    pub fn bit(self) -> u64 {
        1 << (self as u32)
    }

    /// The serialised name, for example `placed`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Fact::Library => "library",
            Fact::Netlist => "netlist",
            Fact::Constraints => "constraints",
            Fact::Floorplan => "floorplan",
            Fact::Placed => "placed",
            Fact::Legal => "legal",
            Fact::Parasitics => "parasitics",
        }
    }
}

/// A set of [`Fact`]s. It serialises as a sorted array of fact names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct FactSet(u64);

impl FactSet {
    /// The empty set.
    #[must_use]
    pub fn new() -> FactSet {
        FactSet(0)
    }

    /// True if `f` is in the set.
    #[must_use]
    pub fn contains(self, f: Fact) -> bool {
        self.0 & f.bit() != 0
    }

    /// Adds `f`.
    pub fn insert(&mut self, f: Fact) {
        self.0 |= f.bit();
    }

    /// Removes `f`.
    pub fn remove(&mut self, f: Fact) {
        self.0 &= !f.bit();
    }

    /// The facts in the set, in declaration order.
    pub fn iter(self) -> impl Iterator<Item = Fact> {
        Fact::ALL.into_iter().filter(move |f| self.contains(*f))
    }

    /// The set as bits, one per fact (see [`Fact::bit`]).
    #[must_use]
    pub fn bits(self) -> u64 {
        self.0
    }

    /// The set with these bits, or `None` if a bit names no fact.
    #[must_use]
    pub fn from_bits(bits: u64) -> Option<FactSet> {
        let known = Fact::ALL.iter().fold(0, |acc, f| acc | f.bit());
        (bits & !known == 0).then_some(FactSet(bits))
    }
}

impl FromIterator<Fact> for FactSet {
    fn from_iter<I: IntoIterator<Item = Fact>>(iter: I) -> FactSet {
        let mut s = FactSet::new();
        for f in iter {
            s.insert(f);
        }
        s
    }
}

impl Serialize for FactSet {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut names: Vec<Fact> = self.iter().collect();
        names.sort();
        names.serialize(s)
    }
}

impl<'de> Deserialize<'de> for FactSet {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<FactSet, D::Error> {
        let facts = Vec::<Fact>::deserialize(d)?;
        let set: FactSet = facts.iter().copied().collect();
        if set.iter().count() != facts.len() {
            return Err(D::Error::custom("a fact appears twice"));
        }
        Ok(set)
    }
}

impl JsonSchema for FactSet {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "FactSet".into()
    }

    fn json_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        Vec::<Fact>::json_schema(g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The index of a fact in `ALL`. The `match` has no wildcard, so a new fact does not
    /// compile until it is listed here, and the test then checks `ALL` and `bit` agree.
    fn index(f: Fact) -> usize {
        match f {
            Fact::Library => 0,
            Fact::Netlist => 1,
            Fact::Constraints => 2,
            Fact::Floorplan => 3,
            Fact::Placed => 4,
            Fact::Legal => 5,
            Fact::Parasitics => 6,
        }
    }

    #[test]
    fn all_lists_every_fact_in_order() {
        for (i, f) in Fact::ALL.into_iter().enumerate() {
            assert_eq!(index(f), i, "{}", f.name());
            assert_eq!(f.bit(), 1 << i);
        }
        assert_eq!(Fact::ALL.len(), 1 + index(Fact::Parasitics));
    }

    #[test]
    fn fact_names_are_snake_case() {
        for f in Fact::ALL {
            let v = serde_json::to_value(f).unwrap();
            assert_eq!(v, serde_json::json!(f.name()));
            assert!(
                f.name()
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c == b'_')
            );
            let back: Fact = serde_json::from_value(v).unwrap();
            assert_eq!(back, f);
        }
        assert_eq!(Fact::ALL.len(), 7);
    }

    #[test]
    fn fact_bits_follow_declaration_order() {
        for (i, f) in Fact::ALL.into_iter().enumerate() {
            assert_eq!(f.bit(), 1 << i);
        }
    }

    #[test]
    fn fact_set_bits_round_trip() {
        let s: FactSet = [Fact::Netlist, Fact::Placed].into_iter().collect();
        assert_eq!(s.bits(), 0b1_0010);
        assert_eq!(FactSet::from_bits(s.bits()), Some(s));
        assert_eq!(FactSet::from_bits(0), Some(FactSet::new()));
        assert_eq!(FactSet::from_bits(1 << 7), None);
        assert_eq!(FactSet::from_bits(u64::MAX), None);
        let mut t = s;
        t.remove(Fact::Netlist);
        assert!(!t.contains(Fact::Netlist) && t.contains(Fact::Placed));
        assert_eq!(s.iter().collect::<Vec<_>>(), [Fact::Netlist, Fact::Placed]);
    }

    #[test]
    fn fact_set_serialises_as_sorted_names() {
        let s: FactSet = [Fact::Placed, Fact::Netlist].into_iter().collect();
        let v = serde_json::to_value(s).unwrap();
        assert_eq!(v, serde_json::json!(["netlist", "placed"]));
        assert_eq!(serde_json::from_value::<FactSet>(v).unwrap(), s);
        assert!(serde_json::from_str::<FactSet>(r#"["placed","placed"]"#).is_err());
        assert!(serde_json::from_str::<FactSet>(r#"["nope"]"#).is_err());
    }
}
