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
//! 9. The edits are made by `record::apply_ops`: one OR node for a group whose synchronous
//!    control wins over its enable, one gate node per group, and one `set_dff_controls` for
//!    every moved flop.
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
//! threads times one SAT batch (`SatCone`). Nothing is sized by the node count of the design.

mod check;
mod key;
mod prove;
mod record;
mod share;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::{Code, Diagnostic};
use sc_api::live::Live;
use sc_bit::{BModuleId, NodeId, NodeKind, SeqId};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};
use sc_kernel::{Env, Job, TaskKey, sort_by, try_map};
use sc_sat::{Budget, SatKnobs};

use crate::knobs::ClockGateKnobs;

pub use check::ClockGateRefinement;
use record::apply_ops;
pub use record::{GateEn, GateOp, GateRecord, RelKind, Relation, Why};

use crate::codes::{
    SYN1201, SYN1202, SYN1203, SYN1204, SYN1205, SYN1206, SYN1207, SYN1208, SYN1209, SYN1210,
    SYN1217, SYN1218, SYN1219, SYN1220,
};
use crate::dce::BitSubject;
use crate::map::gates::take_clock_gates_with;
use crate::map::seq::gate_shape;
use crate::matchlib::MatchLib;
use key::{Key, Outcome, Trace};
use sc_api::fact::Fact;
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use share::{Fate, ShareOpts, Shared};

/// The registers of one chunk of the parallel look.
const CHUNK: usize = 4096;

/// The most names a class reports.
const FIRST: usize = 5;

/// The options of the pass.
#[derive(Clone, Debug)]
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
    /// Per module (module order) and class; a module without register bits is left out.
    pub classes: Vec<(String, BTreeMap<GateClass, ClassCount>)>,
    /// Per module (module order), the register bits in groups that an equality the budget did
    /// not decide kept apart, with the number of them that have a gate anyway. These bits are
    /// also in a class of `classes`.
    pub equal_open: Vec<EqualOpen>,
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
struct Counts(BTreeMap<(u32, GateClass), (u64, Firsts)>);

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

    /// Adds the counts of `other`.
    fn merge(&mut self, other: Counts) {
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
    /// A group that joins the gate of an implied enable drops its own enable, so it loads in
    /// every cycle the gate clocks it.
    ImpliedDropsEnable,
}

impl ClockGateFault {
    /// Every fault, in a fixed order.
    pub const ALL: [ClockGateFault; 2] = [
        ClockGateFault::WidthExclusive,
        ClockGateFault::ImpliedDropsEnable,
    ];

    /// The name of the fault as the `MUTATE:` line of a case writes it after `clock_gating.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ClockGateFault::WidthExclusive => "width_exclusive",
            ClockGateFault::ImpliedDropsEnable => "implied_drops_enable",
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
            last: Arc::default(),
            report: GateReport::default(),
            gates_by_module: Vec::new(),
        }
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
        }
        out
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
            GateClass::ClockNotTraced => (
                SYN1208,
                format!(
                    "{n} register bits have a clock that is not traced to a module input through clock gates ({names})"
                ),
            ),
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
        Some(
            Diagnostic::new(code, format!("module {module}: {text}")).with_payload(
                serde_json::json!({"module": module, "bits": n, "first": count.first}),
            ),
        )
    }

    fn finish_classes(&mut self, ir: &sc_bit::BitIr, counts: Counts, gates: &BTreeMap<u32, u32>) {
        let mut at: Option<u32> = None;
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

impl ClockGating<'_> {
    /// Fills `report.equal_open` from the counts of the groups an open equality kept apart.
    fn finish_open(&mut self, ir: &sc_bit::BitIr, open: Counts, gated: &BTreeMap<u32, u64>) {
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
    ])
    .with_codes(&[
        "SYN1201", "SYN1202", "SYN1203", "SYN1204", "SYN1205", "SYN1206", "SYN1207", "SYN1208",
        "SYN1209", "SYN1210", "SYN1211", "SYN1212", "SYN1216", "SYN1217", "SYN1218", "SYN1219",
        "SYN1220", "SYN1221",
    ])
    .with_phases(&["take", "keys", "group", "share", "apply", "self_check"])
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
}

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
}

/// The prefix of the names of the new gates.
const GATE_PREFIX: &str = "clock_gate_";

/// Looks at the element rows `lo..hi`.
fn look_chunk(
    ir: &sc_bit::BitIr,
    libs: Option<&sc_db::LibSet>,
    has_cell: bool,
    lo: u32,
    hi: u32,
) -> Looked {
    let mut out = Looked::default();
    let mut cache: BTreeMap<sc_bit::Lit, Trace> = BTreeMap::new();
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
        match key::look(ir, libs, &mut cache, n, seq) {
            Outcome::Class(c) => out.counts.add(m.raw(), c, n, seq),
            Outcome::Key(key) => out.keyed.push(Keyed {
                m: m.raw(),
                key,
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

impl ClockGating<'_> {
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
        let starts: Vec<u32> = (0..total).step_by(CHUNK).collect();
        let looked = try_map(&starts, |_, &lo| {
            let hi = lo
                .saturating_add(u32::try_from(CHUNK).unwrap_or(u32::MAX))
                .min(total);
            Ok(look_chunk(ir, libs.as_deref(), has_cell, lo, hi))
        })?;
        let mut counts = Counts::default();
        let mut names: BTreeSet<(u32, String)> = BTreeSet::new();
        let mut keyed: Vec<Keyed> = Vec::with_capacity(looked.iter().map(|l| l.keyed.len()).sum());
        for l in looked {
            counts.merge(l.counts);
            names.extend(l.names);
            keyed.extend(l.keyed);
        }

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
                // The fault `WidthExclusive` asks one bit more than the least width.
                min_width: self.opts.min_width as usize
                    + usize::from(self.fault == Some(ClockGateFault::WidthExclusive)),
                implication: self.opts.implication,
                max_candidates: self.opts.max_candidates as usize,
                prove: self.opts.prove,
            },
            job,
        )?;
        self.report.solver_calls = plan.solver_calls;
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
                        why,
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
        self.report.gates = gate_count;
        self.report.groups = gate_count;
        self.finish_classes(ir, counts, &gates);
        self.finish_open(ir, open, &open_gated);
        apply_ops(&mut subject.ir, &record.ops)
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
