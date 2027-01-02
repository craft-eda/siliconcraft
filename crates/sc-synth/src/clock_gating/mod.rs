//! Clock gate insertion on the Bit IR (the stage `clock_gating`).
//!
//! [`ClockGating`] puts one clock gate in front of every group of rising-edge flops that share
//! a clock literal and an enable literal, and counts every other register bit in a named class
//! ([`GateClass`]). The method is the one of the published clock gating of Yosys
//! (`clockgate`): the enable the RTL already has becomes the enable of a gate.
//!
//! The run is, in order:
//!
//! 1. Without a usable latch-based rising-edge clock-gate cell in the libraries every register
//!    bit is in the class `NoLibraryGate` and the design is not touched.
//! 2. Latches in clock-gate form become clock gates ([`take_clock_gates_with`]), so the
//!    registers behind an RTL gate trace to a module input through it. This call is the
//!    existing take of the map and keeps its cost: a serial scan of the nodes of every module
//!    for latches, then one `BitIr::reads_of` over the latches found. It runs once in a flow,
//!    because the take of the map then finds no latch left that it can take. Its notes are
//!    dropped: the map raises them.
//! 3. The sequential elements of the design are listed by row (`BitIr::seq_count`, not by a walk
//!    of every node) in chunks of `CHUNK` rows that run in parallel. A chunk looks at each flop
//!    and latch (`key::look`), counts the classes of the bits that stay as they are, and returns
//!    the keyed flops and the element names that may clash with a gate name.
//! 4. The counts are added in chunk order; the keyed flops are sorted by `(module, key, node)`,
//!    a total order, with the kernel's parallel sort.
//! 5. The sorted flops are cut into segments of about `CHUNK` entries with the cuts moved to
//!    the next change of `(module, key)`, so no group is split. Segments run in parallel and
//!    give the groups (the flops of one key) in order.
//! 6. Sharing (`share`, see its doc): groups of equal enable functions merge into one gate
//!    (S1), and groups below `min_width` join the gate of an enable they imply (S2, with
//!    `synth.clock_gating.implication`). Every relation is proved by SAT within
//!    `synth.clock_gating.implication_conflicts`; a relation that is not proved is never applied.
//! 7. The classes are counted per group, in chunks in parallel (a group costs its first
//!    `FIRST` names, not its flops).
//! 8. The gates are numbered in module order by one walk over the gated groups, which gives
//!    each its name and its record entries.
//! 9. With the hold search, the data of the bits that got a gate by a found enable is rewritten
//!    under it (`rewrite`, its doc): the node of the condition is its constant, the cones are
//!    rebuilt and each rewrite is proved. Its `Data` ops are first in the record.
//! 10. The edits are made by `record::apply_ops`: one OR node for a group whose synchronous
//!     control wins over its enable, one gate node per group, and one `set_dff_controls` for
//!     every moved flop.
//!
//! Serial parts, all in proportion to the work the pass does and not to the design: the walk of
//! step 8 (one step per gated group, one record entry per moved flop), the concatenation of the
//! chunk results (a copy of the keyed flops and of the groups), the sums of steps 4, 5 and 7
//! (one step per chunk), the merge of the verdicts of step 6 (one step per proof and per
//! merged or joined group) and the node creation and the one write of the moved flops in step
//! 9, which are serial because the Bit IR is one arena whose node IDs follow creation order.
//!
//! Memory: one chunk in flight per thread holds at most `CHUNK` rows of work; every chunk keeps
//! its keyed flops (one entry of 40 bytes for each flop with a traced clock and an enable that
//! is not constant) until the sort, so the bound is threads times `CHUNK` rows plus one entry
//! per such flop of the design, plus one group entry per group, plus the record (one entry per
//! moved flop). The sharing adds threads times the largest union cone of a signature chunk, per
//! active colliding module one `ConeSim` (reusing its `LocalIndex`) of its colliding enables, and
//! threads times one SAT batch (`SatCone`). The hold search (`hold`) adds, for a task (about `TASK_COST` nodes of cones), its `ConeSim`, one solver and at most 68 stored pattern words over the candidate table, and for a module with proved conditions one dense model and kernel graph of the module for the count run (a serial pass over the module's nodes, once per such module, see `hold::ones_of`). Nothing else is sized by the node count of the design.

mod check;
mod cover;
mod hold;
mod key;
mod prove;
use prove::Recycle;
pub(crate) use prove::{Verdict, cone_cost, prove};
mod record;
mod rewrite;
mod share;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::{Code, Diagnostic};
use craft_api::live::Live;
use craft_bit::{BModuleId, NodeId, NodeKind, SeqId};
use craft_kernel::{Env, Job, TaskKey, sort_by, try_map};
use craft_sat::{Budget, SatKnobs};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};

use crate::knobs::ClockGateKnobs;

pub use check::ClockGateRefinement;
pub use cover::{CoverCounts, CoverNoteKind};
use record::apply_ops;
pub use record::{DataBit, GateEn, GateOp, GateRecord, RelKind, Relation, Why};

use crate::codes::{
    SYN1201, SYN1202, SYN1203, SYN1204, SYN1205, SYN1206, SYN1207, SYN1208, SYN1209, SYN1210,
    SYN1217, SYN1218, SYN1219, SYN1220, SYN1221, SYN1224, SYN1225, SYN1228, SYN1230,
};
use crate::dce::BitSubject;
use crate::map::gates::take_clock_gates_with;
use crate::map::seq::gate_shape;
use crate::matchlib::MatchLib;
pub use key::Stop;
use key::{Key, Outcome, Roots, Trace};

mod roots;
use craft_api::fact::Fact;
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
pub use roots::{ConstraintRoots, RootsIn, constraint_roots, defines_clocks, roots_of_design};
use share::{Fate, ShareOpts, Shared};

/// The registers of one chunk of the parallel look.
const CHUNK: usize = 4096;

/// The most names a class reports.
const FIRST: usize = 5;

/// The options of the pass.
#[derive(Clone, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch for each knob of the pass"
)]
pub struct ClockGateOpts {
    /// The fewest register bits of a group that get a gate (`synth.clock_gating.min_width`).
    pub min_width: u32,
    /// Whether a group below `min_width` joins the gate of an enable it implies
    /// (`synth.clock_gating.implication`).
    pub implication: bool,
    /// The settings of the proofs of the pass (its conflict budget is
    /// `synth.clock_gating.implication_conflicts`; its seed also seeds the signatures).
    pub prove: CheckOpts,
    /// The most gated groups a small group asks about (`synth.clock_gating.max_candidates`).
    pub max_candidates: u32,
    /// Whether the pass searches for the enable of a flop that has none, from its hold
    /// condition (`synth.clock_gating.hold`).
    pub hold: bool,
    /// The most levels of a candidate of the hold search (`synth.clock_gating.hold_levels`).
    pub hold_levels: u32,
    /// The most candidates for one bit (`synth.clock_gating.hold_candidates`).
    pub hold_candidates: u32,
    /// The conflicts of one query of the hold search (`synth.clock_gating.hold_conflicts`).
    pub hold_conflicts: u32,
    /// The variables a solver of the hold search holds before it is dropped for a new one
    /// (`synth.clock_gating.hold_vars`).
    pub hold_vars: u32,
    /// The bits a solver of the hold search serves before it is dropped for a new one
    /// (`synth.clock_gating.hold_flops`).
    pub hold_flops: u32,
    /// Whether the pass searches covers over a cut of the data cone for the bits the hold
    /// search left without an enable (`synth.clock_gating.hold_cover`).
    pub hold_cover: bool,
    /// The most variables of a cut of the cover search (`synth.clock_gating.hold_cover_vars`).
    pub hold_cover_vars: u32,
    /// The probability constraints of CPML (`synth.clock_gating.hold_cover_alphas`).
    pub hold_cover_alphas: u32,
    /// The recursion steps of the branch and bound of one bit and constraint
    /// (`synth.clock_gating.hold_cover_steps`).
    pub hold_cover_steps: u32,
    /// Whether the roots of the constraints are in use (`synth.clock_gating.constraint_roots`):
    /// the note `SYN1208` then says where each trace stopped.
    pub constraint_roots: bool,
    /// The settings of the re-proof of the self-check (its conflict budget).
    pub reproof: CheckOpts,
}

impl ClockGateOpts {
    /// The options of the pass from the knobs of the run: `clock_gate` are the knobs of the pass
    /// (those of the options of the pipeline text win there), `check` and `sat` those of the
    /// session, and the seeds come from `env`. The pass proves its relations within
    /// `implication_conflicts`; the re-proof of the self-check keeps `sat.inproc_conflicts`.
    /// The stage `clock_gating` and the pass test host build the pass with it.
    #[must_use]
    pub fn from_knobs(
        clock_gate: &ClockGateKnobs,
        check: &CheckKnobs,
        sat: &SatKnobs,
        env: &Env,
    ) -> Self {
        let reproof = CheckOpts {
            sim_words: u32::try_from(check.sim_words).unwrap_or(u32::MAX),
            budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
            escalation: 0,
            members: MEMBER_TRIES,
            local: check.local_match,
            seed: env.rng(TaskKey(3)).next_u64(),
        };
        let prove = CheckOpts {
            budget: Budget::conflicts(u64::try_from(clock_gate.implication_conflicts).unwrap_or(1)),
            seed: env.rng(TaskKey(4)).next_u64(),
            ..reproof
        };
        ClockGateOpts {
            min_width: u32::try_from(clock_gate.min_width).unwrap_or(u32::MAX),
            implication: clock_gate.implication,
            prove,
            max_candidates: u32::try_from(clock_gate.max_candidates).unwrap_or(u32::MAX),
            hold: clock_gate.hold,
            hold_levels: u32::try_from(clock_gate.hold_levels).unwrap_or(u32::MAX),
            hold_candidates: u32::try_from(clock_gate.hold_candidates).unwrap_or(u32::MAX),
            hold_conflicts: u32::try_from(clock_gate.hold_conflicts).unwrap_or(u32::MAX),
            hold_vars: u32::try_from(clock_gate.hold_vars).unwrap_or(u32::MAX),
            hold_flops: u32::try_from(clock_gate.hold_flops).unwrap_or(u32::MAX),
            hold_cover: clock_gate.hold_cover,
            hold_cover_vars: u32::try_from(clock_gate.hold_cover_vars).unwrap_or(u32::MAX),
            hold_cover_alphas: u32::try_from(clock_gate.hold_cover_alphas).unwrap_or(u32::MAX),
            hold_cover_steps: u32::try_from(clock_gate.hold_cover_steps).unwrap_or(u32::MAX),
            constraint_roots: clock_gate.constraint_roots,
            reproof,
        }
    }
}

/// What became of a register bit. Every live flop and latch bit is in exactly one class.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GateClass {
    /// Gated in a group that shares its enable literal.
    Grouped,
    /// Gated by an implied enable: it joined the gate of an enable that its own implies and
    /// keeps its own enable.
    Implied,
    /// No enable, or a constant one.
    NoEnable,
    /// In a group below the least width.
    BelowWidth,
    /// Left ungated because an implication that the budget did not decide.
    ImplicationUndecided,
    /// Left ungated, in a group that an equality the budget did not decide kept apart.
    EqualUndecided,
    /// Left ungated: the search for an implied enable ended at its limit.
    SearchLimited,
    /// A falling-edge or inverted clock.
    FallingEdge,
    /// A clock that is not traced to a module input.
    ClockNotTraced,
    /// A latch.
    Latch,
    /// The libraries have no usable clock-gate cell.
    NoLibraryGate,
    /// Skipped by the hold search: the window of the bit is over a cap.
    HoldSkipped,
    /// The hold search found no condition, and a query ended undecided at its cap.
    HoldUndecided,
    /// The hold search found no condition, and no query was undecided.
    NoHold,
}

impl GateClass {
    /// Every class, in the order of the stored record and of the outputs.
    pub const ALL: [GateClass; 14] = [
        GateClass::Grouped,
        GateClass::Implied,
        GateClass::NoEnable,
        GateClass::BelowWidth,
        GateClass::ImplicationUndecided,
        GateClass::EqualUndecided,
        GateClass::SearchLimited,
        GateClass::FallingEdge,
        GateClass::ClockNotTraced,
        GateClass::Latch,
        GateClass::NoLibraryGate,
        GateClass::HoldSkipped,
        GateClass::HoldUndecided,
        GateClass::NoHold,
    ];

    /// The name of the class in the outputs and metrics.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            GateClass::Grouped => "grouped",
            GateClass::Implied => "implied",
            GateClass::NoEnable => "no_enable",
            GateClass::BelowWidth => "below_width",
            GateClass::ImplicationUndecided => "implication_undecided",
            GateClass::EqualUndecided => "equal_undecided",
            GateClass::SearchLimited => "search_limited",
            GateClass::FallingEdge => "falling_edge",
            GateClass::ClockNotTraced => "clock_not_traced",
            GateClass::Latch => "latch",
            GateClass::NoLibraryGate => "no_library_gate",
            GateClass::HoldSkipped => "hold_skipped",
            GateClass::HoldUndecided => "hold_undecided",
            GateClass::NoHold => "no_hold",
        }
    }

    /// Whether a register bit of this class has a clock gate from the stage.
    #[must_use]
    pub fn is_gated(self) -> bool {
        matches!(self, GateClass::Grouped | GateClass::Implied)
    }
}

/// The register bits of one class of one module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassCount {
    /// The register bits.
    pub bits: u64,
    /// The names of the first of them in register node order, at most five.
    pub first: Vec<String>,
}

/// What a run did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GateReport {
    /// The clock gates made.
    pub gates: u32,
    /// The groups that got a gate (the same as `gates`).
    pub groups: u32,
    /// The register bits behind the new gates.
    pub gated_bits: u64,
    /// The latches in clock-gate form that became clock gates.
    pub rtl_gates_taken: u32,
    /// The queries the pass asked of the solver (equalities and implications).
    pub solver_calls: u64,
    /// The solvers of the hold search that were dropped for a new one at a bit boundary
    /// (`synth.clock_gating.hold_vars`, `synth.clock_gating.hold_flops`).
    pub hold_recycles: u64,
    /// Per module (module order) and class; a module without register bits is left out.
    pub classes: Vec<(String, BTreeMap<GateClass, ClassCount>)>,
    /// Per module (module order), the register bits in groups that an equality the budget did
    /// not decide kept apart, with the number of them that have a gate anyway. These bits are
    /// also in a class of `classes`.
    pub equal_open: Vec<EqualOpen>,
    /// Per module (module order), the register bits that the hold search left alone because the
    /// module has no sequential model. These bits are also in the class "no enable".
    pub no_model: Vec<NoModel>,
    /// Per module (module order), what the data rewrite did (modules it did not reach are left
    /// out).
    pub rewrites: Vec<Rewrites>,
    /// What the cover search counted.
    pub cover: CoverCounts,
    /// Per module (module order) and kind, the bits a note of the cover search counts.
    pub cover_notes: Vec<CoverNote>,
    /// Per module name, the bits of the class `clock_not_traced` by the kind of their first stop,
    /// in the order of [`Stop::ALL`] (modules with none are left out).
    pub stops: BTreeMap<String, [u64; 4]>,
}

/// The bits that one note of the cover search counts in one module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverNote {
    /// The module.
    pub module: String,
    /// What the note counts.
    pub kind: CoverNoteKind,
    /// The bits and the first names.
    pub count: ClassCount,
}

/// What the data rewrite did in one module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rewrites {
    /// The module.
    pub module: String,
    /// The bits whose data was rewritten.
    pub bits: u64,
    /// The condition nodes that stay because a reader lies outside the gated bits (`SYN1221`).
    pub kept: u64,
    /// The bits whose rewrite was not proved and not applied (`SYN1225`) and the first names.
    pub unproved: ClassCount,
}

/// The register bits of one module that the hold search left alone: no sequential model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoModel {
    /// The module.
    pub module: String,
    /// The register bits and the first names.
    pub count: ClassCount,
}

/// The register bits of one module in groups kept apart by an open equality.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EqualOpen {
    /// The module.
    pub module: String,
    /// The register bits and the first names.
    pub count: ClassCount,
    /// How many of the bits have a gate (their group is gated or joined a gate).
    pub gated: u64,
}

impl GateReport {
    /// The register bits of class `c` over all modules.
    #[must_use]
    pub fn total(&self, c: GateClass) -> u64 {
        self.classes
            .iter()
            .filter_map(|(_, m)| m.get(&c))
            .map(|n| n.bits)
            .sum()
    }

    /// The mean register bits behind one new gate, 0 when there is none.
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "a mean of two counts")]
    pub fn mean_bits_per_gate(&self) -> f64 {
        if self.gates == 0 {
            0.0
        } else {
            self.gated_bits as f64 / f64::from(self.gates)
        }
    }
}

/// The first names of a class as text, with `...` when there are more.
fn names_text(count: &ClassCount) -> String {
    let names = count.first.join(", ");
    if count.bits > count.first.len() as u64 {
        format!("{names}, ...")
    } else {
        names
    }
}

/// The conflict budget of a query as text.
fn conflicts_text(o: &CheckOpts) -> String {
    o.budget
        .conflicts
        .map_or_else(|| "an unlimited number of".to_owned(), |c| c.to_string())
}

/// The smallest registers of a class by node, for the first names.
#[derive(Default)]
struct Firsts(Vec<(NodeId, SeqId)>);

impl Firsts {
    fn add(&mut self, n: NodeId, s: SeqId) {
        let at = self.0.partition_point(|&(x, _)| x < n);
        if at < FIRST {
            self.0.insert(at, (n, s));
            self.0.truncate(FIRST);
        }
    }
}

/// The class counts while they are built, by module (its ID) and class.
#[derive(Default)]
struct Counts(
    BTreeMap<(u32, GateClass), (u64, Firsts)>,
    /// By module: the bits of the class `ClockNotTraced` by the kind of their first stop.
    BTreeMap<u32, [u64; 4]>,
);

impl Counts {
    fn add(&mut self, module: u32, class: GateClass, node: NodeId, seq: SeqId) {
        let entry = self.0.entry((module, class)).or_default();
        entry.0 += 1;
        entry.1.add(node, seq);
    }

    /// Adds the flops of one group (sorted by node): one count for all, the first names from its
    /// first flops, so the cost is the names and not the flops.
    fn add_run(&mut self, module: u32, class: GateClass, flops: &[Keyed]) {
        let entry = self.0.entry((module, class)).or_default();
        entry.0 += flops.len() as u64;
        for k in flops.iter().take(FIRST) {
            entry.1.add(k.node, k.seq);
        }
    }

    /// Counts a bit of the class `ClockNotTraced` that stopped at `stop`.
    fn add_stop(&mut self, module: u32, node: NodeId, seq: SeqId, stop: Stop) {
        self.add(module, GateClass::ClockNotTraced, node, seq);
        self.1.entry(module).or_default()[stop.index()] += 1;
    }

    /// Adds the counts of `other`.
    fn merge(&mut self, other: Counts) {
        for (m, c) in other.1 {
            let e = self.1.entry(m).or_default();
            for (a, b) in e.iter_mut().zip(c) {
                *a += b;
            }
        }
        for (k, (bits, firsts)) in other.0 {
            let e = self.0.entry(k).or_default();
            e.0 += bits;
            for (n, s) in firsts.0 {
                e.1.add(n, s);
            }
        }
    }
}

/// A test-only fault of the pass, by rule. The pass runs without one.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClockGateFault {
    /// A group is gated only when it has more bits than `min_width`, not at least that many.
    WidthExclusive,
    /// The clock sources of the constraints are no roots of the trace.
    RootsIgnored,
    /// The trace ends at a fixed cell when any output pin of it is a root, not only that pin.
    RootAnyOutputPin,
    /// The trace counts the inversions past a root up to the module input.
    ParityPastRoot,
    /// The targets of generated clocks are left out of the roots.
    GeneratedTargetDropped,
    /// Every port of one bit is named as a scalar, so `name[0]` finds nothing.
    PortBitName,
    /// A pin of a kept block is the root on its near side, not its far side.
    HierRootDriverSide,
    /// Only the first mode of the constraints gives roots.
    FirstModeOnly,
    /// The fixed cells and pin buffers inside kept blocks are no objects of the lookup.
    BlockCellsDropped,
    /// The first stop of a trace that ended before a root is always counted as logic.
    StopAlwaysLogic,
    /// A group that joins the gate of an implied enable drops its own enable, so it loads in
    /// every cycle the gate clocks it.
    ImpliedDropsEnable,
    /// The hold search takes a candidate that the filter lets through without a proof.
    TakeUnproved,
    /// The hold search takes the constants as candidates (and a condition with no one in the
    /// run can be chosen, which would hide them).
    AllowConstant,
    /// The hold search does not ask that the data reads the flop (and a condition with no one
    /// in the run can be chosen, which would hide it).
    SkipQRead,
    /// The hold search also looks at flops that have an enable.
    SkipKeyableFilter,
    /// A found enable loses the synchronous reset that wins over it: the gate does not open
    /// for it.
    DropResetTerm,
    /// A group of found enables is gated at any width.
    IgnoreWidth,
    /// A bit with more candidates than the cap is searched with all of them.
    SkipCapCheck,
    /// The search takes an enable that a gate on the clock of the flop has already.
    SkipGateGuard,
    /// The search skips a flop whose gate has the found enable as a literal, but not one whose
    /// gate enable implies it.
    GateEqualOnly,
    /// The count run finds no sequential model for any module, as if `Model::new` failed.
    NoModel,
    /// The window of a candidate goes through the nodes of arithmetic regions.
    CrossRegion,
    /// A query of the hold search has no conflicts to spend.
    StarveConflicts,
    /// The choice of the hold search counts the cycles of a condition without the reset that
    /// opens the gate.
    CountUnmasked,
    /// The data of the gated bits is not rewritten under their enable.
    KeepData,
    /// The node of a condition is replaced even when a reader lies outside the gated bits.
    SkipCompleteCheck,
    /// A data rewrite that was not proved is applied.
    TakeUnprovedRewrite,
    /// The primes of the consensus over the flop are left out of the cover search.
    CoverNoConsensus,
    /// The hold function keeps the synchronous reset as a variable.
    CoverCarryReset,
    /// A register takes a cover only when every bit of it has a hold.
    CoverRegisterAnd,
    /// Only the primes with no complemented literal are taken.
    CoverPosOnly,
    /// A cover with no simulated one is a candidate, and a bit with no prime is searched.
    CoverSkipOnes,
    /// The cut of the data goes through the nodes of arithmetic regions.
    CoverCrossRegion,
    /// Every bit the hold search left is searched, whatever its class.
    CoverSearchAll,
    /// The complete walk of the class stops at the nodes of arithmetic regions.
    CoverWalkStopsAtRegion,
    /// The covers are built but not written in the record.
    CoverSkipRecord,
}

impl ClockGateFault {
    /// Every fault, in a fixed order.
    pub const ALL: [ClockGateFault; 36] = [
        ClockGateFault::BlockCellsDropped,
        ClockGateFault::StopAlwaysLogic,
        ClockGateFault::WidthExclusive,
        ClockGateFault::RootsIgnored,
        ClockGateFault::RootAnyOutputPin,
        ClockGateFault::ParityPastRoot,
        ClockGateFault::GeneratedTargetDropped,
        ClockGateFault::PortBitName,
        ClockGateFault::HierRootDriverSide,
        ClockGateFault::FirstModeOnly,
        ClockGateFault::ImpliedDropsEnable,
        ClockGateFault::TakeUnproved,
        ClockGateFault::AllowConstant,
        ClockGateFault::SkipQRead,
        ClockGateFault::SkipKeyableFilter,
        ClockGateFault::DropResetTerm,
        ClockGateFault::IgnoreWidth,
        ClockGateFault::SkipCapCheck,
        ClockGateFault::SkipGateGuard,
        ClockGateFault::GateEqualOnly,
        ClockGateFault::NoModel,
        ClockGateFault::CrossRegion,
        ClockGateFault::StarveConflicts,
        ClockGateFault::CountUnmasked,
        ClockGateFault::KeepData,
        ClockGateFault::SkipCompleteCheck,
        ClockGateFault::TakeUnprovedRewrite,
        ClockGateFault::CoverNoConsensus,
        ClockGateFault::CoverCarryReset,
        ClockGateFault::CoverRegisterAnd,
        ClockGateFault::CoverPosOnly,
        ClockGateFault::CoverSkipOnes,
        ClockGateFault::CoverCrossRegion,
        ClockGateFault::CoverSearchAll,
        ClockGateFault::CoverWalkStopsAtRegion,
        ClockGateFault::CoverSkipRecord,
    ];

    /// The name of the fault as the `MUTATE:` line of a case writes it after `clock_gating.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ClockGateFault::WidthExclusive => "width_exclusive",
            ClockGateFault::RootsIgnored => "roots_ignored",
            ClockGateFault::RootAnyOutputPin => "root_any_output_pin",
            ClockGateFault::ParityPastRoot => "parity_past_root",
            ClockGateFault::GeneratedTargetDropped => "generated_target_dropped",
            ClockGateFault::PortBitName => "port_bit_name",
            ClockGateFault::HierRootDriverSide => "hier_root_driver_side",
            ClockGateFault::FirstModeOnly => "first_mode_only",
            ClockGateFault::BlockCellsDropped => "block_cells_dropped",
            ClockGateFault::StopAlwaysLogic => "stop_always_logic",
            ClockGateFault::ImpliedDropsEnable => "implied_drops_enable",
            ClockGateFault::TakeUnproved => "take_unproved",
            ClockGateFault::AllowConstant => "allow_constant",
            ClockGateFault::SkipQRead => "skip_q_read",
            ClockGateFault::SkipKeyableFilter => "skip_keyable_filter",
            ClockGateFault::DropResetTerm => "drop_reset_term",
            ClockGateFault::IgnoreWidth => "ignore_width",
            ClockGateFault::SkipCapCheck => "skip_cap_check",
            ClockGateFault::SkipGateGuard => "skip_gate_guard",
            ClockGateFault::GateEqualOnly => "gate_equal_only",
            ClockGateFault::NoModel => "no_model",
            ClockGateFault::CrossRegion => "cross_region",
            ClockGateFault::StarveConflicts => "starve_conflicts",
            ClockGateFault::CountUnmasked => "count_unmasked",
            ClockGateFault::KeepData => "keep_data",
            ClockGateFault::SkipCompleteCheck => "skip_complete_check",
            ClockGateFault::TakeUnprovedRewrite => "take_unproved_rewrite",
            ClockGateFault::CoverNoConsensus => "cover_no_consensus",
            ClockGateFault::CoverCarryReset => "cover_carry_reset",
            ClockGateFault::CoverRegisterAnd => "cover_register_and",
            ClockGateFault::CoverPosOnly => "cover_pos_only",
            ClockGateFault::CoverSkipOnes => "cover_skip_ones",
            ClockGateFault::CoverCrossRegion => "cover_cross_region",
            ClockGateFault::CoverSearchAll => "cover_search_all",
            ClockGateFault::CoverWalkStopsAtRegion => "cover_walk_stops_at_region",
            ClockGateFault::CoverSkipRecord => "cover_skip_record",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<ClockGateFault> {
        ClockGateFault::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// The clock gate pass.
pub struct ClockGating<'a> {
    lib: &'a MatchLib,
    opts: ClockGateOpts,
    /// A fault for the tests of the pass; `None` in every run of the flow.
    pub fault: Option<ClockGateFault>,
    /// The nodes that end the clock trace besides the module inputs: the clock sources of the
    /// constraints, ascending and once each (`constraint_roots`). The pass is a pure function of
    /// the Bit IR, the libraries and these.
    pub roots: Vec<NodeId>,
    /// The record of the last run, for a caller that reads what it did (the check gets its own
    /// copy of the pointer from the run).
    last: Arc<GateRecord>,
    /// What the last run did.
    pub report: GateReport,
    /// The new gates of each module of `report.classes`.
    gates_by_module: Vec<u32>,
}

impl<'a> ClockGating<'a> {
    /// A pass that gates with the clock-gate cells of `lib`.
    #[must_use]
    pub fn new(lib: &'a MatchLib, opts: ClockGateOpts) -> ClockGating<'a> {
        ClockGating {
            lib,
            opts,
            fault: None,
            roots: Vec::new(),
            last: Arc::default(),
            report: GateReport::default(),
            gates_by_module: Vec::new(),
        }
    }

    /// The cells of the root nodes that are fixed-cell outputs, for the fault
    /// `root_any_output_pin`; `None` without it.
    fn root_cells(&self, ir: &craft_bit::BitIr) -> Option<Vec<u32>> {
        if self.fault != Some(ClockGateFault::RootAnyOutputPin) {
            return None;
        }
        let mut cells: Vec<u32> = self
            .roots
            .iter()
            .filter(|&&n| ir.node_kind(n) == NodeKind::CellOut)
            .map(|&n| ir.fanins(n)[0].raw())
            .collect();
        cells.sort_unstable();
        cells.dedup();
        Some(cells)
    }

    /// Whether the note `SYN1208` says where each trace stopped (`ClockGateOpts::constraint_roots`).
    #[must_use]
    pub fn roots_in_use(&self) -> bool {
        self.opts.constraint_roots
    }

    /// What the last run did, in the order it did it.
    #[must_use]
    pub fn record(&self) -> &GateRecord {
        &self.last
    }

    /// One note per non-empty class per module (module order, then class order). When the
    /// libraries have no clock-gate cell the only class note is `SYN1210`, once. The notes of
    /// the latches in clock-gate form that stay latches (`SYN0419` to `SYN0422`) are the map's;
    /// the class `Latch` counts and names them here.
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let no_cell = self.report.total(GateClass::NoLibraryGate);
        if no_cell > 0 {
            out.push(
                Diagnostic::new(
                    SYN1210,
                    format!(
                        "the libraries have no usable latch-based clock-gate cell for rising-edge registers, so none of the {no_cell} register bits is gated"
                    ),
                )
                .with_payload(serde_json::json!({"bits": no_cell})),
            );
        }
        let mut open = self.report.equal_open.iter().peekable();
        let mut no_model = self.report.no_model.iter().peekable();
        let mut rewrites = self.report.rewrites.iter().peekable();
        let mut cover = self.report.cover_notes.iter().peekable();
        for (i, (module, classes)) in self.report.classes.iter().enumerate() {
            for (class, count) in classes {
                let gates = self.gates_by_module.get(i).copied().unwrap_or(0);
                if let Some(d) = self.class_note(module, *class, count, gates) {
                    out.push(d);
                }
            }
            // Both lists are in module order, so they are walked together.
            while let Some(o) = open.next_if(|o| o.module == *module) {
                out.push(self.equal_open_note(o));
            }
            while let Some(o) = no_model.next_if(|o| o.module == *module) {
                out.push(no_model_note(o));
            }
            while let Some(o) = rewrites.next_if(|o| o.module == *module) {
                out.extend(rewrite_notes(o));
            }
            while let Some(o) = cover.next_if(|o| o.module == *module) {
                out.push(self.cover_note(o));
            }
        }
        out
    }

    fn cover_note(&self, o: &CoverNote) -> Diagnostic {
        let (n, names) = (o.count.bits, names_text(&o.count));
        let text = match o.kind {
            CoverNoteKind::ZeroHold => (
                SYN1228,
                format!(
                    "{n} register bits have no value of their cut at which they hold, so no cover exists ({names})"
                ),
            ),
            CoverNoteKind::StepCap => (
                SYN1230,
                format!(
                    "{n} register bits hit the cap of {} steps of the cover search, which kept the best selection so far ({names})",
                    self.opts.hold_cover_steps
                ),
            ),
        };
        Diagnostic::new(text.0, format!("module {}: {}", o.module, text.1)).with_payload(
            serde_json::json!({"module": o.module, "bits": n, "first": o.count.first}),
        )
    }

    fn equal_open_note(&self, o: &EqualOpen) -> Diagnostic {
        let c = conflicts_text(&self.opts.prove);
        let (n, k) = (o.count.bits, o.gated);
        let names = names_text(&o.count);
        Diagnostic::new(
            SYN1206,
            format!(
                "module {}: {n} register bits are in groups whose enable equals another group's enable by simulation but was not proved within {c} conflicts, so they stay apart; {k} of them have a gate ({names})",
                o.module
            ),
        )
        .with_payload(serde_json::json!({
            "module": o.module, "bits": n, "gated": k, "first": o.count.first,
        }))
    }

    fn class_note(
        &self,
        module: &str,
        class: GateClass,
        count: &ClassCount,
        gates: u32,
    ) -> Option<Diagnostic> {
        let n = count.bits;
        let names = names_text(count);
        let w = self.opts.min_width;
        let c = conflicts_text(&self.opts.prove);
        let mut stop_payload: Option<serde_json::Value> = None;
        let (code, text) = match class {
            GateClass::Grouped => (
                SYN1201,
                format!(
                    "{n} register bits share {gates} new clock gates by their enable ({names})"
                ),
            ),
            GateClass::Implied => (
                SYN1202,
                format!(
                    "{n} register bits joined the gate of an enable that their own enable implies, and keep their own enable ({names})"
                ),
            ),
            GateClass::ImplicationUndecided => (
                SYN1205,
                format!(
                    "{n} register bits stay ungated: an implication to a gated enable was not decided within {c} conflicts ({names})"
                ),
            ),
            GateClass::SearchLimited => (
                SYN1217,
                format!(
                    "{n} register bits stay ungated: the search for an implied enable ended at its limit of {} candidates, or their enable has no signature to search by ({names})",
                    share::SCAN_PER_CANDIDATE * self.opts.max_candidates as usize
                ),
            ),
            GateClass::NoEnable => (
                SYN1203,
                format!("{n} register bits have no enable, so no gate stops their clock ({names})"),
            ),
            GateClass::BelowWidth => (
                SYN1204,
                format!(
                    "{n} register bits are in groups below {w} bits and get no new gate ({names})"
                ),
            ),
            GateClass::FallingEdge => (
                SYN1207,
                format!(
                    "{n} register bits are on a falling or inverted clock, and the pass gates rising-edge flops only ({names})"
                ),
            ),
            GateClass::ClockNotTraced if !self.opts.constraint_roots => (
                SYN1208,
                format!(
                    "{n} register bits have a clock that is not traced to a module input through clock gates ({names})"
                ),
            ),
            GateClass::ClockNotTraced => {
                let stops = self.report.stops.get(module).copied().unwrap_or_default();
                let by_stop = Stop::ALL
                    .iter()
                    .zip(stops)
                    .filter(|&(_, c)| c > 0)
                    .map(|(s, c)| format!("{c} at {}", s.name()))
                    .collect::<Vec<_>>()
                    .join(", ");
                let payload: serde_json::Map<String, serde_json::Value> = Stop::ALL
                    .iter()
                    .zip(stops)
                    .map(|(s, c)| (s.name().to_owned(), c.into()))
                    .collect();
                stop_payload = Some(serde_json::Value::Object(payload));
                (
                    SYN1208,
                    format!(
                        "{n} register bits have a clock that is not traced to a module input or a clock source of the constraints through clock gates, library gate cells and buffers; the first stop was {by_stop} ({names})"
                    ),
                )
            }
            GateClass::Latch => (
                SYN1209,
                format!("{n} latch bits are not gated: the pass gates flops only ({names})"),
            ),
            GateClass::HoldSkipped | GateClass::HoldUndecided | GateClass::NoHold => hold_text(
                class,
                n,
                &names,
                (self.opts.hold_candidates, self.opts.hold_conflicts),
            ),
            // The run-wide note of `NoLibraryGate` is `SYN1210`; the note of an equality that
            // the budget did not decide is `SYN1206` (`equal_open_note`), which also counts the
            // bits of such groups that have a gate.
            GateClass::NoLibraryGate | GateClass::EqualUndecided => return None,
        };
        let mut payload = serde_json::json!({"module": module, "bits": n, "first": count.first});
        if let Some(stops) = stop_payload {
            payload["first_stop"] = stops;
        }
        Some(Diagnostic::new(code, format!("module {module}: {text}")).with_payload(payload))
    }

    fn finish_classes(
        &mut self,
        ir: &craft_bit::BitIr,
        counts: Counts,
        gates: &BTreeMap<u32, u32>,
    ) {
        let mut at: Option<u32> = None;
        for (m, st) in counts.1 {
            let name = ir.module_name(BModuleId::new(m)).to_owned();
            self.report.stops.insert(name, st);
        }
        for ((m, class), (bits, firsts)) in counts.0 {
            if at != Some(m) {
                at = Some(m);
                let module = ir.module_name(BModuleId::new(m)).to_owned();
                self.report.classes.push((module, BTreeMap::new()));
                self.gates_by_module
                    .push(gates.get(&m).copied().unwrap_or(0));
            }
            let first = firsts
                .0
                .iter()
                .map(|&(_, s)| ir.str(ir.seq_name(s)).to_owned())
                .collect();
            if let Some((_, classes)) = self.report.classes.last_mut() {
                classes.insert(class, ClassCount { bits, first });
            }
        }
    }
}

/// The notes of the data rewrite of one module: the nodes that stay, the rewrites not proved.
fn rewrite_notes(o: &Rewrites) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if o.kept > 0 {
        out.push(
            Diagnostic::new(
                SYN1221,
                format!(
                    "module {}: {} hold condition nodes are not replaced by their constant in the data of the gated bits: a flop, a port, an instance pin or a gate outside those data cones reads them",
                    o.module, o.kept
                ),
            )
            .with_payload(serde_json::json!({"module": o.module, "nodes": o.kept})),
        );
    }
    if o.unproved.bits > 0 {
        let (n, names) = (o.unproved.bits, names_text(&o.unproved));
        out.push(
            Diagnostic::new(
                SYN1225,
                format!(
                    "module {}: the data of {n} gated bits is not rewritten under their enable, the rewrite was not proved ({names})",
                    o.module
                ),
            )
            .with_payload(serde_json::json!({
                "module": o.module, "bits": n, "first": o.unproved.first,
            })),
        );
    }
    out
}

/// The note of a module whose hold search was skipped for want of a sequential model.
fn no_model_note(o: &NoModel) -> Diagnostic {
    let (n, names) = (o.count.bits, names_text(&o.count));
    Diagnostic::new(
        SYN1224,
        format!(
            "module {}: no hold condition is chosen: the module has no sequential model, so {n} register bits stay in the class no enable ({names})",
            o.module
        ),
    )
    .with_payload(serde_json::json!({
        "module": o.module, "bits": n, "first": o.count.first,
    }))
}

impl ClockGating<'_> {
    /// Fills `report.rewrites` from the counts of the data rewrite.
    fn finish_rewrites(
        &mut self,
        ir: &craft_bit::BitIr,
        modules: &BTreeMap<u32, rewrite::ModuleCount>,
    ) {
        for (&m, c) in modules {
            self.report.rewrites.push(Rewrites {
                module: ir.module_name(BModuleId::new(m)).to_owned(),
                bits: c.rewritten,
                kept: c.kept,
                unproved: ClassCount {
                    bits: c.unproved,
                    first: c
                        .first
                        .iter()
                        .map(|&s| ir.str(ir.seq_name(s)).to_owned())
                        .collect(),
                },
            });
        }
    }

    /// Fills `report.no_model` from the counts of the bits of modules with no model.
    fn finish_no_model(&mut self, ir: &craft_bit::BitIr, counts: Counts) {
        for ((m, _), (bits, firsts)) in counts.0 {
            let first = firsts
                .0
                .iter()
                .map(|&(_, s)| ir.str(ir.seq_name(s)).to_owned())
                .collect();
            self.report.no_model.push(NoModel {
                module: ir.module_name(BModuleId::new(m)).to_owned(),
                count: ClassCount { bits, first },
            });
        }
    }

    /// Fills `report.equal_open` from the counts of the groups an open equality kept apart.
    fn finish_open(&mut self, ir: &craft_bit::BitIr, open: Counts, gated: &BTreeMap<u32, u64>) {
        for ((m, _), (bits, firsts)) in open.0 {
            let first = firsts
                .0
                .iter()
                .map(|&(_, s)| ir.str(ir.seq_name(s)).to_owned())
                .collect();
            self.report.equal_open.push(EqualOpen {
                module: ir.module_name(BModuleId::new(m)).to_owned(),
                count: ClassCount { bits, first },
                gated: gated.get(&m).copied().unwrap_or(0),
            });
        }
    }
}

impl ClockGating<'_> {
    /// The description of the pass. The implication proofs stay inside the pass; the check
    /// proves the relations again within `sat.inproc_conflicts`, and an open one is a note
    /// (`SYN1212`).
    pub const META: PassMeta = PassMeta::new(
        "clock_gating",
        "Put a clock gate in front of the registers that share an enable",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit, Fact::Library], &[Fact::Bit])
    .with_knobs(&["synth", "run.self_check", "sat"])
    .with_options(&[
        ("min_width", "synth.clock_gating.min_width"),
        ("implication", "synth.clock_gating.implication"),
        (
            "implication_conflicts",
            "synth.clock_gating.implication_conflicts",
        ),
        ("max_candidates", "synth.clock_gating.max_candidates"),
        ("hold", "synth.clock_gating.hold"),
        ("hold_levels", "synth.clock_gating.hold_levels"),
        ("hold_candidates", "synth.clock_gating.hold_candidates"),
        ("hold_conflicts", "synth.clock_gating.hold_conflicts"),
        ("hold_vars", "synth.clock_gating.hold_vars"),
        ("hold_flops", "synth.clock_gating.hold_flops"),
        ("hold_cover", "synth.clock_gating.hold_cover"),
        ("hold_cover_vars", "synth.clock_gating.hold_cover_vars"),
        ("hold_cover_alphas", "synth.clock_gating.hold_cover_alphas"),
        ("hold_cover_steps", "synth.clock_gating.hold_cover_steps"),
    ])
    .with_codes(&[
        "SYN1201", "SYN1202", "SYN1203", "SYN1204", "SYN1205", "SYN1206", "SYN1207", "SYN1208",
        "SYN1209", "SYN1210", "SYN1211", "SYN1212", "SYN1216", "SYN1217", "SYN1218", "SYN1219",
        "SYN1220", "SYN1221", "SYN1222", "SYN1223", "SYN1224", "SYN1225", "SYN1226", "SYN1228",
        "SYN1230", "SYN1231",
    ])
    .with_phases(&[
        "take",
        "keys",
        "hold",
        "cover",
        "group",
        "share",
        "apply",
        "rewrite",
        "self_check",
    ])
    .with_facts(&[Fact::Bit, Fact::Library], &[], &[Fact::Netlist])
    .with_gate("synth.clock_gating.enable")
    .with_check(CheckKind::Output {
        by: OutputBy::Prove {
            conflicts: "sat.inproc_conflicts",
        },
    });
}

impl Pass<BitSubject> for ClockGating<'_> {
    type Evidence = Arc<GateRecord>;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut BitSubject,
        env: &mut Env,
    ) -> Result<Arc<GateRecord>, Diagnostic> {
        self.report = GateReport::default();
        self.gates_by_module.clear();
        self.last = Arc::default();
        let mut record = GateRecord::default();
        self.build(subject, &mut record, &env.live, &env.job)?;
        self.last = Arc::new(record);
        Ok(Arc::clone(&self.last))
    }
}

/// One keyed flop: the sort key is `(module, key, node)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Keyed {
    m: u32,
    key: Key,
    node: NodeId,
    seq: SeqId,
    /// The index of its hold relation among the found enables, or `NOT_FOUND`.
    found: u32,
}

/// The `found` of a flop whose enable is its own.
const NOT_FOUND: u32 = u32::MAX;

impl Keyed {
    fn same_group(&self, o: &Keyed) -> bool {
        self.m == o.m && self.key == o.key
    }
}

/// What one chunk of sequential element rows found.
#[derive(Default)]
struct Looked {
    counts: Counts,
    keyed: Vec<Keyed>,
    /// `(module, name)` of the elements whose name starts like a new gate.
    names: Vec<(u32, String)>,
    /// The bits the hold search looks at.
    search: Vec<hold::Searched>,
}

/// The prefix of the names of the new gates.
const GATE_PREFIX: &str = "clock_gate_";

/// Looks at the element rows `lo..hi`.
fn look_chunk(
    ir: &craft_bit::BitIr,
    libs: Option<&craft_db::LibSet>,
    has_cell: bool,
    (lo, hi): (u32, u32),
    (search, fault): (bool, Option<ClockGateFault>),
    roots: &Roots<'_>,
) -> Looked {
    let mut out = Looked::default();
    let mut cache: BTreeMap<craft_bit::Lit, Trace> = BTreeMap::new();
    for i in lo..hi {
        let seq = SeqId::new(i);
        let Some((m, n)) = ir.seq_live(seq) else {
            continue;
        };
        let name = ir.str(ir.seq_name(seq));
        if name.starts_with(GATE_PREFIX) {
            out.names.push((m.raw(), name.to_owned()));
        }
        if !matches!(ir.node_kind(n), NodeKind::Dff | NodeKind::Latch) {
            continue;
        }
        if !has_cell {
            out.counts.add(m.raw(), GateClass::NoLibraryGate, n, seq);
            continue;
        }
        match key::look(ir, libs, roots, &mut cache, n, seq, search) {
            Outcome::Class(c) => out.counts.add(m.raw(), c, n, seq),
            Outcome::NotTraced(stop) => {
                let stop = if fault == Some(ClockGateFault::StopAlwaysLogic) {
                    Stop::Logic
                } else {
                    stop
                };
                out.counts.add_stop(m.raw(), n, seq, stop);
            }
            // The fault lets the search see a flop that has an enable.
            Outcome::Key(_) | Outcome::Search
                if search && fault == Some(ClockGateFault::SkipKeyableFilter) =>
            {
                out.search.push(hold::Searched {
                    m: m.raw(),
                    node: n,
                    seq,
                });
            }
            Outcome::Key(key) => out.keyed.push(Keyed {
                m: m.raw(),
                key,
                node: n,
                seq,
                found: NOT_FOUND,
            }),
            Outcome::Search => out.search.push(hold::Searched {
                m: m.raw(),
                node: n,
                seq,
            }),
        }
    }
    out
}

/// A group of keyed flops (one module, one key): its place in the sorted array.
#[derive(Copy, Clone, Debug)]
struct Group {
    at: usize,
    len: usize,
}

/// Cuts the sorted flops of one segment (which starts at `base` in the whole array) into groups.
fn cut_groups(flops: &[Keyed], base: usize) -> Vec<Group> {
    let mut groups = Vec::new();
    let mut start = 0;
    while start < flops.len() {
        let len = flops[start..].partition_point(|k| k.same_group(&flops[start]));
        groups.push(Group {
            at: base + start,
            len,
        });
        start += len;
    }
    groups
}

/// The classes of the groups `lo..hi`: the counts of every class, the counts of the groups an
/// open equality kept apart, and for each module how many bits of those have a gate.
fn classify(
    keyed: &[Keyed],
    groups: &[Group],
    plan: &Shared,
    (lo, hi): (usize, usize),
) -> (Counts, Counts, BTreeMap<u32, u64>) {
    let mut counts = Counts::default();
    let mut open = Counts::default();
    let mut open_gated: BTreeMap<u32, u64> = BTreeMap::new();
    for (i, group) in groups.iter().enumerate().take(hi).skip(lo) {
        let flops = &keyed[group.at..group.at + group.len];
        let m = flops[0].m;
        let is_open = plan.open_equal.contains(&i);
        let class = if plan.gated.binary_search(&i).is_ok() {
            GateClass::Grouped
        } else {
            match plan.fates.get(&i) {
                Some(Fate::Merged) => GateClass::Grouped,
                Some(Fate::Joined) => GateClass::Implied,
                Some(Fate::ImplicationUndecided) => GateClass::ImplicationUndecided,
                Some(Fate::SearchLimited) => GateClass::SearchLimited,
                None if is_open => GateClass::EqualUndecided,
                None => GateClass::BelowWidth,
            }
        };
        counts.add_run(m, class, flops);
        if is_open {
            open.add_run(m, GateClass::EqualUndecided, flops);
            if matches!(class, GateClass::Grouped | GateClass::Implied) {
                *open_gated.entry(m).or_default() += group.len as u64;
            }
        }
    }
    (counts, open, open_gated)
}

/// What the hold search hands to the grouping.
#[derive(Default)]
struct Holds {
    /// The hold relations of the bits with a found enable, in the order of `Keyed::found`.
    relations: Vec<Relation>,
    /// The bits of the modules with no sequential model (one class), counted by module.
    no_model: Counts,
    /// The queries asked.
    calls: u64,
    /// The solvers of the hold search that were dropped for a new one.
    recycles: u64,
    /// The bits the hold search left without an enable, their class and the class of their
    /// complete walk (counted after the cover search, which may find an enable for them).
    missed: Vec<(hold::Searched, GateClass)>,
    /// The bits whose enable the cover search found: the data rewrite leaves them alone (it
    /// puts the node of one condition at its constant, and a cover is no node of the data).
    from_cover: BTreeSet<SeqId>,
}

impl ClockGating<'_> {
    /// The hold search over the `searched` bits. A bit with an enable becomes a keyed flop, any
    /// other is counted in its class. The search is parallel by task (`hold`); this part is one
    /// step for each searched bit (edit-sized).
    fn search_holds(
        &self,
        ir: &craft_bit::BitIr,
        searched: &[hold::Searched],
        job: &Job,
        counts: &mut Counts,
        keyed: &mut Vec<Keyed>,
    ) -> Result<Holds, Diagnostic> {
        let mut out = Holds::default();
        if searched.is_empty() {
            return Ok(out);
        }
        let mut bits = searched.to_vec();
        sort_by(&mut bits, |a, b| (a.m, a.seq).cmp(&(b.m, b.seq)));
        let found = hold::search(ir, &bits, &self.hold_opts(), job)?;
        out.calls = found.calls;
        out.recycles = found.recycles;
        out.missed = found.missed;
        // A module with no model keeps its bits in the class "no enable".
        for s in found.no_model {
            counts.add(s.m, GateClass::NoEnable, s.node, s.seq);
            out.no_model.add(s.m, GateClass::NoEnable, s.node, s.seq);
        }
        for f in found.found {
            self.push_found(ir, &f, keyed, &mut out.relations);
        }
        Ok(out)
    }

    /// The settings of the hold search (and of the proofs of the cover search).
    fn hold_opts(&self) -> hold::HoldOpts {
        let conflicts = if self.fault == Some(ClockGateFault::StarveConflicts) {
            0
        } else {
            u64::from(self.opts.hold_conflicts)
        };
        hold::HoldOpts {
            levels: self.opts.hold_levels,
            candidates: self.opts.hold_candidates,
            prove: CheckOpts {
                budget: Budget::conflicts(conflicts),
                ..self.opts.prove
            },
            recycle: Recycle {
                vars: self.opts.hold_vars,
                bits: self.opts.hold_flops,
            },
            fault: self.fault,
        }
    }

    /// A found enable becomes a keyed flop and its hold relation.
    fn push_found(
        &self,
        ir: &craft_bit::BitIr,
        f: &hold::Found,
        keyed: &mut Vec<Keyed>,
        relations: &mut Vec<Relation>,
    ) {
        let info = ir.seq_info(f.seq);
        let Some(clk) = info.clk else {
            debug_assert!(false, "a searched bit has a clock");
            return;
        };
        let mut key = key::key_with(ir, clk, info.sync_ctrl.map(|(r, _)| r), f.g);
        if self.fault == Some(ClockGateFault::DropResetTerm) {
            key.srst = None;
        }
        keyed.push(Keyed {
            m: f.m,
            key,
            node: f.node,
            seq: f.seq,
            found: u32::try_from(relations.len()).unwrap_or(u32::MAX),
        });
        relations.push(f.rel);
    }

    /// The cover search over the bits the hold search left (`hold_cover`), then the classes of
    /// the bits that stay. The search proves before it builds. The covers that registers chose
    /// are built here (serial, through a hash table local to the build, once for each module:
    /// at most `MAX_COVERS` covers of at most `MAX_COVER_LITS` literals for each register that
    /// chose one) and recorded as `GateOp::Cover` at the front of the record, so the replay
    /// makes the same nodes. Returns the number of those ops.
    fn cover_search(
        &mut self,
        subject: &mut BitSubject,
        record: &mut GateRecord,
        holds: &mut Holds,
        (counts, keyed): (&mut Counts, &mut Vec<Keyed>),
        (live, job): (&Live, &Job),
    ) -> Result<usize, Diagnostic> {
        let missed = std::mem::take(&mut holds.missed);
        let count_missed = |counts: &mut Counts, skip: &BTreeSet<(u32, SeqId)>| {
            for (s, class) in &missed {
                if !skip.contains(&(s.m, s.seq)) {
                    counts.add(s.m, *class, s.node, s.seq);
                }
            }
        };
        if !self.opts.hold_cover || missed.is_empty() {
            count_missed(counts, &BTreeSet::new());
            return Ok(0);
        }
        let _phase = live.phase("cover");
        let hopts = self.hold_opts();
        let copts = cover::CoverOpts {
            vars: self.opts.hold_cover_vars,
            alphas: self.opts.hold_cover_alphas,
            steps: self.opts.hold_cover_steps,
            min_width: self.opts.min_width,
        };
        let searched: Vec<hold::Searched> = missed.iter().map(|(s, _)| *s).collect();
        let mut plan = cover::plan(&subject.ir, &searched, &copts, &hopts, job)?;
        // The covers that enough bits took, by module and canonical form.
        let mut width: Widths<'_> = BTreeMap::new();
        for c in &plan.chosen {
            let e = width.entry((c.m, &c.cover)).or_insert((0, c.bits[0]));
            e.0 += c.bits.len();
        }
        let min = self.opts.min_width as usize;
        let mut lit_of: BTreeMap<(u32, Vec<Vec<craft_bit::Lit>>), craft_bit::Lit> = BTreeMap::new();
        let mut by_module: BTreeMap<u32, Vec<Vec<Vec<craft_bit::Lit>>>> = BTreeMap::new();
        for ((m, cover), (n, first)) in &width {
            if *n < min {
                continue;
            }
            // A gate on the clock of the first bit that has this condition already gives it
            // back: nothing is built (a second run, or an RTL gate with that enable).
            if let Some(l) = existing_condition(&subject.ir, first, cover) {
                lit_of.insert((*m, (*cover).clone()), l);
            } else {
                by_module.entry(*m).or_default().push((*cover).clone());
            }
        }
        let before = subject.ir.node_count();
        let mut ops = 0;
        for (m, covers) in &by_module {
            let id = BModuleId::new(*m);
            let lits = record::build_covers(&mut subject.ir, id, covers)?;
            for (c, l) in covers.iter().zip(lits) {
                lit_of.insert((*m, c.clone()), l);
            }
            if self.fault != Some(ClockGateFault::CoverSkipRecord) {
                record.ops.push(GateOp::Cover {
                    m: id,
                    covers: covers.clone(),
                });
                ops += 1;
            }
        }
        plan.counts.covers_built = by_module.values().map(Vec::len).sum::<usize>() as u64;
        plan.counts.covers_chosen = width.len() as u64;
        plan.counts.cover_nodes = u64::from(subject.ir.node_count() - before);
        let ir = &subject.ir;
        let mut taken: BTreeSet<(u32, SeqId)> = BTreeSet::new();
        for c in &plan.chosen {
            let Some(&cond) = lit_of.get(&(c.m, c.cover.clone())) else {
                continue;
            };
            let g = cond.not();
            for s in &c.bits {
                let info = ir.seq_info(s.seq);
                let r = info.sync_ctrl.map_or(craft_bit::Lit::FALSE, |(r, _)| r);
                // A gate on the clock of the flop has this enable already.
                if self.fault != Some(ClockGateFault::SkipGateGuard)
                    && hold::gate_present(ir, &hold::gate_enables(ir, info.clk), r, g)
                {
                    continue;
                }
                let found = hold::Found {
                    m: s.m,
                    node: s.node,
                    seq: s.seq,
                    g,
                    rel: Relation {
                        m: BModuleId::new(s.m),
                        kind: RelKind::Hold {
                            q: craft_bit::Lit::new(s.node, false),
                            r,
                        },
                        a: g,
                        b: info.data,
                    },
                };
                taken.insert((s.m, s.seq));
                holds.from_cover.insert(s.seq);
                self.push_found(ir, &found, keyed, &mut holds.relations);
            }
        }
        count_missed(counts, &taken);
        plan.counts.found = taken.len() as u64;
        self.report.cover = plan.counts.clone();
        self.finish_cover_notes(ir, &plan);
        Ok(ops)
    }

    /// Fills `report.cover_notes` from the events of the cover search.
    fn finish_cover_notes(&mut self, ir: &craft_bit::BitIr, plan: &cover::Plan) {
        let mut by: BTreeMap<(u32, CoverNoteKind), (u64, Firsts)> = BTreeMap::new();
        for e in &plan.events {
            let c = by.entry((e.bit.m, e.kind)).or_default();
            c.0 += 1;
            c.1.add(e.bit.node, e.bit.seq);
        }
        for ((m, kind), (bits, firsts)) in by {
            let first = firsts
                .0
                .iter()
                .map(|&(_, s)| ir.str(ir.seq_name(s)).to_owned())
                .collect();
            self.report.cover_notes.push(CoverNote {
                module: ir.module_name(BModuleId::new(m)).to_owned(),
                kind,
                count: ClassCount { bits, first },
            });
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one pass in phases: take, keys, group, apply"
    )]
    fn build(
        &mut self,
        subject: &mut BitSubject,
        record: &mut GateRecord,
        live: &Live,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        let has_cell = self
            .lib
            .clock_gates()
            .iter()
            .any(|c| gate_shape(c).is_some());
        if has_cell {
            let _take = live.phase("take");
            // The notes of the latches it refuses are the map's: its take refuses the same
            // latches again and raises each note once. Here they stay in the class `Latch`.
            let (_, takes) = take_clock_gates_with(&mut subject.ir, self.lib)?;
            self.report.rtl_gates_taken = u32::try_from(takes.len()).unwrap_or(u32::MAX);
            record.takes = takes;
        }
        let libs = subject.libs.clone();
        let ir = &subject.ir;
        let keys = live.phase("keys");

        // The look at the element rows, a chunk per task; the sums in chunk order.
        let total = ir.seq_count();
        let root_cells = self.root_cells(ir);
        let roots = Roots {
            nodes: if self.fault == Some(ClockGateFault::RootsIgnored) {
                &[]
            } else {
                &self.roots
            },
            cells: root_cells.as_deref(),
            past: self.fault == Some(ClockGateFault::ParityPastRoot),
        };
        let starts: Vec<u32> = (0..total).step_by(CHUNK).collect();
        let looked = try_map(&starts, |_, &lo| {
            let hi = lo
                .saturating_add(u32::try_from(CHUNK).unwrap_or(u32::MAX))
                .min(total);
            Ok(look_chunk(
                ir,
                libs.as_deref(),
                has_cell,
                (lo, hi),
                (self.opts.hold, self.fault),
                &roots,
            ))
        })?;
        let mut counts = Counts::default();
        let mut searched: Vec<hold::Searched> = Vec::new();
        let mut names: BTreeSet<(u32, String)> = BTreeSet::new();
        let mut keyed: Vec<Keyed> = Vec::with_capacity(looked.iter().map(|l| l.keyed.len()).sum());
        for l in looked {
            counts.merge(l.counts);
            names.extend(l.names);
            keyed.extend(l.keyed);
            searched.extend(l.search);
        }
        // The hold search: a found enable is the key of the bit, so the width, the sharing and
        // the classes count it as they count the enable of the RTL.
        let hold_phase = live.phase("hold");
        let mut found = self.search_holds(ir, &searched, job, &mut counts, &mut keyed)?;
        drop(hold_phase);
        let covers = self.cover_search(
            subject,
            record,
            &mut found,
            (&mut counts, &mut keyed),
            (live, job),
        )?;
        let ir = &subject.ir;

        // The groups: a total order, then segments cut at the changes of `(module, key)`.
        sort_by(&mut keyed, Ord::cmp);
        drop(keys);
        let group = live.phase("group");
        let mut cuts = vec![0usize];
        while let Some(&from) = cuts.last() {
            let mut to = (from + CHUNK).min(keyed.len());
            if to < keyed.len() {
                let last = keyed[to - 1];
                to = to - 1 + keyed[to - 1..].partition_point(|k| k.same_group(&last));
            }
            if to == from {
                break;
            }
            cuts.push(to);
        }
        let segments: Vec<(usize, usize)> = cuts.windows(2).map(|w| (w[0], w[1])).collect();
        let groups: Vec<Group> =
            try_map(&segments, |_, &(a, b)| Ok(cut_groups(&keyed[a..b], a)))?.concat();
        drop(group);

        // The sharing: equal enable functions, implied enables.
        let share = live.phase("share");
        let plan = share::run(
            ir,
            &keyed,
            &groups,
            &ShareOpts {
                // The fault `WidthExclusive` asks one bit more than the least width,
                // `IgnoreWidth` none.
                min_width: if self.fault == Some(ClockGateFault::IgnoreWidth) {
                    1
                } else {
                    self.opts.min_width as usize
                        + usize::from(self.fault == Some(ClockGateFault::WidthExclusive))
                },
                implication: self.opts.implication,
                max_candidates: self.opts.max_candidates as usize,
                prove: self.opts.prove,
            },
            job,
        )?;
        self.report.solver_calls = plan.solver_calls + found.calls;
        self.report.hold_recycles = found.recycles;
        let classed = try_map(&chunk_ranges(groups.len()), |_, &range| {
            Ok(classify(&keyed, &groups, &plan, range))
        })?;
        let mut open = Counts::default();
        let mut open_gated: BTreeMap<u32, u64> = BTreeMap::new();
        for (c, o, g) in classed {
            counts.merge(c);
            open.merge(o);
            for (m, n) in g {
                *open_gated.entry(m).or_default() += n;
            }
        }
        drop(share);

        // The join: gates are numbered in module order, one step per gated group.
        let _apply = live.phase("apply");
        let fault = self.fault;
        let mut gates: BTreeMap<u32, u32> = BTreeMap::new();
        let mut ors = 0u32;
        let mut gate_count = 0u32;
        let hold_base = u32::try_from(plan.relations.len()).unwrap_or(u32::MAX);
        for &gi in &plan.gated {
            let g = groups[gi];
            let first = keyed[g.at];
            let m = BModuleId::new(first.m);
            let index = gates.entry(first.m).or_insert(0);
            let mut name = format!("{GATE_PREFIX}{index}");
            *index += 1;
            while !names.insert((first.m, name.clone())) {
                name.push('_');
            }
            let en = match first.key.srst {
                Some(srst) => {
                    record.ops.push(GateOp::Or {
                        m,
                        en: first.key.en,
                        srst,
                    });
                    ors += 1;
                    GateEn::Or(ors - 1)
                }
                None => GateEn::Lit(first.key.en),
            };
            record.ops.push(GateOp::Gate {
                m,
                clk: first.key.clk,
                en,
                name,
                origin_of: first.node,
            });
            let mut moves = |at: usize, keep_en: bool, why: Why| {
                let len = groups[at].len;
                self.report.gated_bits += len as u64;
                let from = groups[at].at;
                record
                    .ops
                    .extend(keyed[from..from + len].iter().map(|k| GateOp::Move {
                        seq: k.seq,
                        gate: gate_count,
                        keep_en,
                        why: if k.found == NOT_FOUND {
                            why
                        } else {
                            Why::Hold {
                                hold: hold_base + k.found,
                                equal: match why {
                                    Why::Equal(i) => Some(i),
                                    _ => None,
                                },
                            }
                        },
                    }));
            };
            moves(gi, false, Why::Literal);
            for &(member, rel) in plan.merged.get(&gi).into_iter().flatten() {
                moves(member, false, Why::Equal(rel));
            }
            for &(small, rel) in plan.joined.get(&gi).into_iter().flatten() {
                moves(
                    small,
                    fault != Some(ClockGateFault::ImpliedDropsEnable),
                    Why::Implied(rel),
                );
            }
            gate_count += 1;
        }
        record.relations = plan.relations;
        // Only the hold relations that a move rests on are recorded: the found enable of a bit
        // that stays ungated is no edit.
        let mut used: Vec<u32> = Vec::new();
        let mut on_gate: Vec<rewrite::Gated> = Vec::new();
        for op in &record.ops {
            if let GateOp::Move {
                seq,
                why: Why::Hold { hold, .. },
                ..
            } = op
            {
                let rel = found.relations[(*hold - hold_base) as usize];
                if let RelKind::Hold { r, .. } = rel.kind
                    && !found.from_cover.contains(seq)
                {
                    on_gate.push(rewrite::Gated {
                        m: rel.m,
                        seq: *seq,
                        g: rel.a,
                        r,
                    });
                }
                used.push(*hold - hold_base);
            }
        }
        used.sort_unstable();
        used.dedup();
        for op in &mut record.ops {
            if let GateOp::Move {
                why: Why::Hold { hold, .. },
                ..
            } = op
                && let Ok(rank) = used.binary_search(&(*hold - hold_base))
            {
                *hold = hold_base + u32::try_from(rank).unwrap_or(u32::MAX);
            }
        }
        record
            .relations
            .extend(used.iter().map(|&i| found.relations[i as usize]));
        self.report.gates = gate_count;
        self.report.groups = gate_count;
        self.finish_classes(ir, counts, &gates);
        self.finish_open(ir, open, &open_gated);
        self.finish_no_model(ir, found.no_model);
        // The data rewrite makes its nodes before the gates, so its ops come first.
        let rewritten = {
            let _phase = live.phase("rewrite");
            let at = u32::try_from(record.relations.len()).unwrap_or(u32::MAX);
            let opts = rewrite::RewriteOpts {
                prove: self.opts.prove,
                fault: self.fault,
            };
            rewrite::rewrite(&mut subject.ir, &on_gate, at, &opts, job)?
        };
        record.relations.extend(rewritten.relations);
        self.finish_rewrites(&subject.ir, &rewritten.modules);
        apply_ops(&mut subject.ir, &record.ops[covers..])?;
        record.ops.splice(covers..covers, rewritten.ops);
        Ok(())
    }
}

/// The code and the text of the note of a class of the hold search, for `n` bits with the first
/// `names`.
fn hold_text(class: GateClass, n: u64, names: &str, caps: (u32, u32)) -> (Code, String) {
    match class {
        GateClass::HoldSkipped => (
            SYN1218,
            format!(
                "{n} register bits are skipped by the hold search: the cone of their data has more than {} candidates ({names})",
                caps.0
            ),
        ),
        GateClass::HoldUndecided => (
            SYN1219,
            format!(
                "{n} register bits have no hold condition, and a query was not decided within {} conflicts ({names})",
                caps.1
            ),
        ),
        GateClass::NoHold => (
            SYN1220,
            format!("{n} register bits have no hold condition ({names})"),
        ),
        other => unreachable!("{} is no class of the hold search", other.name()),
    }
}

/// The chunks of `CHUNK` groups of `0..n`.
fn chunk_ranges(n: usize) -> Vec<(usize, usize)> {
    (0..n)
        .step_by(CHUNK)
        .map(|lo| (lo, (lo + CHUNK).min(n)))
        .collect()
}

/// The bits that took each cover of a module, with the first of them.
type Widths<'a> = BTreeMap<(u32, &'a Vec<Vec<craft_bit::Lit>>), (usize, hold::Searched)>;

/// The condition `c` of the cover `cover` when a gate on the clock of `bit` has the enable `!c`
/// as a function of the nodes of the cover (the cone of the enable ends at them): its literal.
/// At most 16 variables; a cone that reads another node is no match.
fn existing_condition(
    ir: &craft_bit::BitIr,
    bit: &hold::Searched,
    cover: &[Vec<craft_bit::Lit>],
) -> Option<craft_bit::Lit> {
    let mut leaves: Vec<u32> = cover.iter().flatten().map(|l| l.node().raw()).collect();
    leaves.sort_unstable();
    leaves.dedup();
    let n = u8::try_from(leaves.len())
        .ok()
        .filter(|&n| n <= craft_logic::isop::MAX_VARS)?;
    let mut want = craft_logic::Tt::zero(n);
    for cube in cover {
        let mut t = craft_logic::Tt::one(n);
        for l in cube {
            let v = u8::try_from(leaves.binary_search(&l.node().raw()).ok()?).ok()?;
            let x = craft_logic::Tt::var(n, v);
            t = &t & &if l.is_compl() { !x } else { x };
        }
        want = &want | &t;
    }
    let view = craft_logic::BitView::new(ir, |_| 0).through_regions();
    for ge in hold::gate_enables(ir, ir.seq_info(bit.seq).clk) {
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        let mut stack = vec![ge.node().raw()];
        let mut closed = true;
        while let Some(x) = stack.pop() {
            if x == 0 || leaves.binary_search(&x).is_ok() || !seen.insert(x) {
                continue;
            }
            if seen.len() > 4096 {
                closed = false;
                break;
            }
            let Some(f) = craft_logic::FaninView::view_fanins(&view, x) else {
                closed = false;
                break;
            };
            stack.extend(f.iter().map(|l| l.node()));
        }
        if !closed {
            continue;
        }
        let mut have = craft_logic::refactor::cone_truth(&view, ge.node().raw(), &leaves);
        if ge.is_compl() {
            have = !have;
        }
        if have == !want.clone() {
            return Some(ge.not());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notes_of_the_hold_classes_name_their_code_and_cap() {
        let (c, t) = hold_text(GateClass::HoldSkipped, 3, "a, b", (1000, 10));
        assert_eq!(c, SYN1218);
        assert_eq!(
            t,
            "3 register bits are skipped by the hold search: the cone of their data has more than 1000 candidates (a, b)"
        );
        let (c, t) = hold_text(GateClass::HoldUndecided, 2, "q", (1000, 10));
        assert_eq!(c, SYN1219);
        assert_eq!(
            t,
            "2 register bits have no hold condition, and a query was not decided within 10 conflicts (q)"
        );
        let (c, t) = hold_text(GateClass::NoHold, 1, "r", (1000, 10));
        assert_eq!(c, SYN1220);
        assert_eq!(t, "1 register bits have no hold condition (r)");
    }

    #[test]
    fn the_hold_classes_are_ungated_and_named() {
        for (c, name) in [
            (GateClass::HoldSkipped, "hold_skipped"),
            (GateClass::HoldUndecided, "hold_undecided"),
            (GateClass::NoHold, "no_hold"),
        ] {
            assert!(!c.is_gated());
            assert_eq!(c.name(), name);
            assert!(GateClass::ALL.contains(&c));
        }
    }
}
