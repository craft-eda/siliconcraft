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
    /// A gate-level netlist is loaded (Verilog, DEF or Bookshelf) or made by the stage `map`
    /// of `synthesize`. Needed by every engine.
    Netlist,
    /// The SDC subset is loaded (clocks, I/O delays, loads). Needed by STA.
    Constraints,
    /// Die, rows and I/O pins exist (`floorplan.init`). Needed by placement.
    Floorplan,
    /// Every movable instance has a position (global placement). Needed by
    /// legalisation, wirelength metrics and STA wire models.
    Placed,
    /// Positions sit on rows and sites without overlap (legalisation; kept by detailed
    /// placement). Needed by detailed placement. Broken by any move or
    /// resize; for example sizing invalidates `legal`.
    Legal,
    /// The wire parasitics of the placement were written (`io.write_spef`). Invalidated
    /// by every command that moves cells.
    Parasitics,
    /// RTL sources are read (`read`). Needed by elaboration and by `synth.check`.
    Rtl,
    /// The design has a Word IR (`elaborate`). Needed by Word IR passes, datapath
    /// exploration, lowering and reselection.
    Word,
    /// Every adder region of the Bit IR has its architecture chosen (the stage `datapath`).
    /// Broken by Word IR optimisation.
    Datapath,
    /// The design has a Bit IR (the stage `lower`). Needed by sequential and logic
    /// optimisation and by mapping. Broken by Word IR optimisation and datapath
    /// exploration.
    Bit,
    /// The clock trees of the `ctree` record match the netlist and the placement
    /// (`cts.adopt`). Transactions whose clock-cell edits the record's hooks absorb keep it;
    /// global and detailed placement break it.
    ClockTree,
    /// Every net has a global route, stored in the `groute` extension (`route.global`).
    /// Broken by every command that moves or resizes a cell or changes a net. Needed by
    /// `io.write_guides`.
    GlobalRouted,
    /// The regular wiring of the design was made by detailed routing (`route.detailed`) or ECO
    /// routing (`route.eco`) for the netlist and placement it has now. A command that invalidates
    /// `global_routed` also invalidates this fact, so a step that needs wiring that fits the
    /// design can require it; `route.eco` needs no such wiring, it makes it fit again.
    DetailedRouted,
}

impl Fact {
    /// Every fact, in declaration order.
    pub const ALL: [Fact; 14] = [
        Fact::Library,
        Fact::Netlist,
        Fact::Constraints,
        Fact::Floorplan,
        Fact::Placed,
        Fact::Legal,
        Fact::Parasitics,
        Fact::Rtl,
        Fact::Word,
        Fact::Datapath,
        Fact::Bit,
        Fact::ClockTree,
        Fact::GlobalRouted,
        Fact::DetailedRouted,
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
            Fact::Rtl => "rtl",
            Fact::Word => "word",
            Fact::Datapath => "datapath",
            Fact::Bit => "bit",
            Fact::ClockTree => "clock_tree",
            Fact::GlobalRouted => "global_routed",
            Fact::DetailedRouted => "detailed_routed",
        }
    }
}

/// The facts one part of a command needs, provides and breaks: the body of the command before
/// or after its passes (`CommandMeta::with_frame`), or one pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameFacts {
    /// Facts that must hold before the part runs.
    pub requires: &'static [Fact],
    /// Facts that hold after the part.
    pub provides: &'static [Fact],
    /// Facts the part breaks.
    pub invalidates: &'static [Fact],
}

impl FrameFacts {
    /// No fact.
    pub const NONE: FrameFacts = FrameFacts {
        requires: &[],
        provides: &[],
        invalidates: &[],
    };

    /// The three lists.
    #[must_use]
    pub const fn new(
        requires: &'static [Fact],
        provides: &'static [Fact],
        invalidates: &'static [Fact],
    ) -> FrameFacts {
        FrameFacts {
            requires,
            provides,
            invalidates,
        }
    }
}

/// What a synthesis command needs, provides and breaks (spec section 9). The `CommandMeta`
/// of each `synth.*` command uses its row of [`SYNTH_CONTRACTS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SynthContract {
    /// The command name.
    pub command: &'static str,
    /// Facts that must hold before the command runs.
    pub requires: &'static [Fact],
    /// Facts that hold after the command.
    pub provides: &'static [Fact],
    /// Facts the command breaks.
    pub invalidates: &'static [Fact],
}

/// The synthesis contracts, one row per command, in flow order.
pub const SYNTH_CONTRACTS: [SynthContract; 12] = [
    SynthContract {
        command: "read",
        requires: &[],
        provides: &[Fact::Rtl],
        invalidates: &[],
    },
    SynthContract {
        command: "elaborate",
        requires: &[Fact::Rtl],
        provides: &[Fact::Word],
        invalidates: &[],
    },
    SynthContract {
        command: "design.block",
        requires: &[],
        provides: &[],
        invalidates: &[Fact::Bit],
    },
    SynthContract {
        command: "synth.word_opt",
        requires: &[Fact::Word],
        provides: &[],
        invalidates: &[Fact::Datapath, Fact::Bit, Fact::Netlist],
    },
    SynthContract {
        command: "synth.datapath",
        requires: &[Fact::Bit, Fact::Library, Fact::Constraints],
        provides: &[Fact::Datapath],
        invalidates: &[Fact::Netlist],
    },
    SynthContract {
        command: "synth.lower",
        requires: &[Fact::Word, Fact::Library],
        provides: &[Fact::Bit],
        invalidates: &[Fact::Netlist],
    },
    SynthContract {
        command: "synth.seq_opt",
        requires: &[Fact::Bit],
        provides: &[],
        invalidates: &[Fact::Netlist],
    },
    SynthContract {
        command: "synth.remove_unread",
        requires: &[Fact::Bit],
        provides: &[],
        invalidates: &[Fact::Netlist],
    },
    // The pass `relax_area` of this stage reads the library and the constraints through its trial
    // map and declares them in its own `reads`. They are not required here: a fact in `requires`
    // is a hard precondition (`APP0701`), and a design with no constraints must still run the
    // stage (the pass then notes `SYN0938` and changes nothing). The contract has no form for a
    // read that is optional.
    SynthContract {
        command: "synth.logic_opt",
        requires: &[Fact::Bit],
        provides: &[],
        invalidates: &[Fact::Netlist],
    },
    SynthContract {
        command: "synth.clock_gating",
        requires: &[Fact::Bit, Fact::Library],
        provides: &[],
        invalidates: &[Fact::Netlist],
    },
    SynthContract {
        command: "synth.map",
        requires: &[Fact::Bit, Fact::Library, Fact::Constraints],
        provides: &[Fact::Netlist],
        invalidates: &[],
    },
    SynthContract {
        command: "synth.check",
        requires: &[Fact::Rtl, Fact::Netlist],
        provides: &[],
        invalidates: &[],
    },
];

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
            Fact::Rtl => 7,
            Fact::Word => 8,
            Fact::Datapath => 9,
            Fact::Bit => 10,
            Fact::ClockTree => 11,
            Fact::GlobalRouted => 12,
            Fact::DetailedRouted => 13,
        }
    }

    #[test]
    fn all_lists_every_fact_in_order() {
        for (i, f) in Fact::ALL.into_iter().enumerate() {
            assert_eq!(index(f), i, "{}", f.name());
            assert_eq!(f.bit(), 1 << i);
        }
        assert_eq!(Fact::ALL.len(), 1 + index(Fact::DetailedRouted));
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
        assert_eq!(Fact::ALL.len(), 14);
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
        assert_eq!(FactSet::from_bits(1 << 14), None);
        assert!(FactSet::from_bits(1 << 13).is_some());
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

    #[test]
    fn new_facts_have_pinned_bits() {
        assert_eq!(Fact::Rtl.bit(), 1 << 7);
        assert_eq!(Fact::Word.bit(), 1 << 8);
        assert_eq!(Fact::Datapath.bit(), 1 << 9);
        assert_eq!(Fact::Bit.bit(), 1 << 10);
        assert_eq!(Fact::Rtl.name(), "rtl");
        assert_eq!(Fact::Word.name(), "word");
        assert_eq!(Fact::Datapath.name(), "datapath");
        assert_eq!(Fact::Bit.name(), "bit");
    }

    #[test]
    fn synth_contracts_match_spec() {
        use Fact::{Bit, Constraints, Datapath, Library, Netlist, Rtl, Word};
        type Row = (
            &'static str,
            &'static [Fact],
            &'static [Fact],
            &'static [Fact],
        );
        let rows: [Row; 12] = [
            ("read", &[], &[Rtl], &[]),
            ("elaborate", &[Rtl], &[Word], &[]),
            ("design.block", &[], &[], &[Bit]),
            ("synth.word_opt", &[Word], &[], &[Datapath, Bit, Netlist]),
            (
                "synth.datapath",
                &[Bit, Library, Constraints],
                &[Datapath],
                &[Netlist],
            ),
            ("synth.lower", &[Word, Library], &[Bit], &[Netlist]),
            ("synth.seq_opt", &[Bit], &[], &[Netlist]),
            ("synth.remove_unread", &[Bit], &[], &[Netlist]),
            ("synth.logic_opt", &[Bit], &[], &[Netlist]),
            ("synth.clock_gating", &[Bit, Library], &[], &[Netlist]),
            ("synth.map", &[Bit, Library, Constraints], &[Netlist], &[]),
            ("synth.check", &[Rtl, Netlist], &[], &[]),
        ];
        for (row, c) in rows.iter().zip(SYNTH_CONTRACTS.iter()) {
            assert_eq!(c.command, row.0);
            assert_eq!(c.requires, row.1, "{} requires", row.0);
            assert_eq!(c.provides, row.2, "{} provides", row.0);
            assert_eq!(c.invalidates, row.3, "{} invalidates", row.0);
        }
    }

    #[test]
    fn netlist_doc_names_the_map_stage() {
        let s = serde_json::to_string(&schemars::schema_for!(Fact)).unwrap();
        assert!(s.contains("the stage `map`"), "{s}");
    }
}
