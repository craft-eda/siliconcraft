//! Facts about the registers of a module that a mapper reads off the source: an enum register
//! holds one of its values (IEEE 1800-2023 6.19), the selector of a `unique` or `priority` case
//! without `default` matches one of its labels, the labels of a `unique case (1'b1)` are one-hot
//! (12.5.3). They are proposals, never rules of the model: a cast can put any value in an enum
//! variable (6.19.4), and a case can be violated. The search takes them as candidate lemmas and
//! keeps only the ones the induction proves.

use crate::ir::Bits4;

/// What a fact is read from.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum FactKind {
    /// A register run of an enum type, or a member of enum type of a packed struct in it.
    Enum,
    /// An enum-typed input port of an instance: the registers that feed its connection (through
    /// slices, concatenations, inversions and the data arms of a selection) hold one of the
    /// values of the port type. The registers need not have the enum type themselves.
    EnumPort,
    /// The selector of a `unique` or `priority` case without `default`, with constant labels.
    Case,
    /// The one-bit labels of a `unique` or `unique0` case on the selector `1'b1`.
    OneHot,
}

impl FactKind {
    /// Every kind, in a fixed order.
    pub const ALL: [FactKind; 4] = [
        FactKind::Enum,
        FactKind::EnumPort,
        FactKind::Case,
        FactKind::OneHot,
    ];

    /// A short name, for counts.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FactKind::Enum => "enum",
            FactKind::EnumPort => "enum-port",
            FactKind::Case => "case",
            FactKind::OneHot => "onehot",
        }
    }
}

/// One bit of a register of the module, read as stored or inverted.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct RegLit {
    /// The register, by its index in `Module::regs`.
    pub reg: u32,
    /// The bit, 0 the least significant.
    pub bit: u32,
    /// The fact reads the complement of the stored bit.
    pub inverted: bool,
}

/// The register bits `bits` together take the values of one of the cubes `allowed` (bit `k` of
/// a cube is the value of `bits[k]`; an x bit takes either value).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Fact {
    /// What the fact is read from.
    pub kind: FactKind,
    /// The construct, for people: the type, register or case it comes from.
    pub source: String,
    /// The bits, one per position.
    pub bits: Vec<RegLit>,
    /// The cubes, each as wide as `bits`.
    pub allowed: Vec<Bits4>,
}

/// The facts of a model, by module.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Facts {
    /// The facts of each module, indexed by `ModuleId`.
    pub modules: Vec<Vec<Fact>>,
    /// The facts the mapper read but could not place on register bits, by kind
    /// ([`FactKind::ALL`] order): no bit is a register bit of the module, or the fact is wider
    /// than the mapper records.
    pub unresolved: [u64; 4],
    /// The positions left out of facts that kept others (a bit that is not a register bit, or
    /// a register bit named twice): the fact holds on the others, with the cubes projected.
    pub positions_dropped: u64,
    /// The type nodes the walks for enum facts visited, all modules (each walk stops at a
    /// fixed bound, so this is bounded by the walks).
    pub walk_visits: u64,
}
