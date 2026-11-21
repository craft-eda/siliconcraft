//! Clock gate insertion on the Bit IR (`synth.clock_gate`).
//!
//! [`ClockGatePass`] puts one clock gate in front of every group of rising-edge flops that share
//! a clock literal and an enable literal, and counts every other register bit in a named class
//! ([`GateClass`]). The method is the one of the published clock gating of Yosys
//! (`clockgate`): the enable the RTL already has becomes the enable of a gate.
//!
//! The run is, in order:
//!
//! 1. Without a usable latch-based rising-edge clock-gate cell in the libraries every register
//!    bit is in the class `NoLibraryGate` and the design is not touched.
//! 2. Latches in clock-gate form become clock gates ([`take_clock_gates_with`]), so the
//!    registers behind an RTL gate trace to a module input through it.
//! 3. Every flop and latch bit of every module is looked at (`key::look`): chunks of
//!    `CHUNK` registers run in parallel; the result of a chunk depends on the IR only.
//! 4. Per module the keyed flops are sorted by `(key, register node)`, a total order, and cut
//!    into groups. A group of at least `min_width` bits gets a gate; the others are counted.
//! 5. The edits are made by `record::apply_ops`: one OR node for a group whose synchronous
//!    control wins over its enable, one gate node per group, and one `set_dff_controls` for
//!    every moved flop.
//!
//! Serial parts: the sort of keyed flops per module is the kernel's parallel sort; the creation
//! of the gate and OR nodes and the one write of the moved flops are serial because the Bit IR
//! is one arena whose node IDs follow creation order. That part is edit-sized: one node per
//! group and one write per moved register, so it does not grow with the design but with the
//! work the pass does.
//!
//! Memory: the chunks hold `CHUNK` found registers each, so threads times `CHUNK` entries at
//! once, plus one entry per keyed flop of the module that is being grouped.

mod key;
mod record;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::PoisonError;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, NodeId, NodeKind, SeqId};
use sc_kernel::{Env, sort_by, try_map};

use record::apply_ops;
pub use record::{GateEn, GateOp, GateRecord, RelKind, Relation, SharedRecord, Why};

use crate::codes::{SYN1201, SYN1203, SYN1204, SYN1207, SYN1208, SYN1209, SYN1210};
use crate::map::gates::take_clock_gates_with;
use crate::map::seq::gate_shape;
use crate::matchlib::MatchLib;
use crate::runner::Pass;
use crate::sweep::BitSubject;
use key::{Found, Key, Outcome};

/// The registers of one chunk of the parallel look.
const CHUNK: usize = 4096;

/// The most names a class reports.
const FIRST: usize = 5;

/// The options of the pass.
#[derive(Clone, Debug)]
pub struct ClockGateOpts {
    /// The fewest register bits of a group that get a gate (`synth.clock_gate.min_width`).
    pub min_width: u32,
}

/// What became of a register bit. Every live flop and latch bit is in exactly one class.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GateClass {
    /// Gated in a group that shares its enable literal.
    Grouped,
    /// Gated by an implied enable.
    Implied,
    /// No enable, or a constant one.
    NoEnable,
    /// In a group below the least width.
    BelowWidth,
    /// An implication that the budget did not decide.
    ImplicationUndecided,
    /// An equality that the budget did not decide.
    EqualUndecided,
    /// A falling-edge or inverted clock.
    FallingEdge,
    /// A clock that is not traced to a module input.
    ClockNotTraced,
    /// A latch.
    Latch,
    /// The libraries have no usable clock-gate cell.
    NoLibraryGate,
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
    /// The solver calls (none until implications are asked).
    pub solver_calls: u64,
    /// Per module (module order) and class; a module without register bits is left out.
    pub classes: Vec<(String, BTreeMap<GateClass, ClassCount>)>,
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

/// The class counts of one module while they are built.
#[derive(Default)]
struct Counts(BTreeMap<GateClass, (u64, Firsts)>);

impl Counts {
    fn add(&mut self, c: GateClass, n: NodeId, s: SeqId) {
        let e = self.0.entry(c).or_default();
        e.0 += 1;
        e.1.add(n, s);
    }
}

/// The clock gate pass.
pub struct ClockGatePass<'a> {
    lib: &'a MatchLib,
    opts: ClockGateOpts,
    record: SharedRecord,
    /// What the last run did.
    pub report: GateReport,
    /// The new gates of each module of `report.classes`.
    gates_by_module: Vec<u32>,
    take_notes: Vec<Diagnostic>,
}

impl<'a> ClockGatePass<'a> {
    /// A pass that gates with the clock-gate cells of `lib`.
    #[must_use]
    pub fn new(lib: &'a MatchLib, opts: ClockGateOpts) -> ClockGatePass<'a> {
        ClockGatePass {
            lib,
            opts,
            record: SharedRecord::default(),
            report: GateReport::default(),
            gates_by_module: Vec::new(),
            take_notes: Vec::new(),
        }
    }

    /// The record the refinement reads (shared, filled by `run`).
    #[must_use]
    pub fn record(&self) -> SharedRecord {
        self.record.clone()
    }

    /// One note per non-empty class per module (module order, then class order), then the notes
    /// of the latches in clock-gate form (`SYN0419` to `SYN0422`). When the libraries have no
    /// clock-gate cell the only class note is `SYN1210`, once.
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
        for (i, (module, classes)) in self.report.classes.iter().enumerate() {
            for (class, count) in classes {
                let gates = self.gates_by_module.get(i).copied().unwrap_or(0);
                if let Some(d) = self.class_note(module, *class, count, gates) {
                    out.push(d);
                }
            }
        }
        out.extend(self.take_notes.iter().cloned());
        out
    }

    fn class_note(
        &self,
        module: &str,
        class: GateClass,
        count: &ClassCount,
        gates: u32,
    ) -> Option<Diagnostic> {
        let n = count.bits;
        let names = count.first.join(", ");
        let names = if n > count.first.len() as u64 {
            format!("{names}, ...")
        } else {
            names
        };
        let w = self.opts.min_width;
        let (code, text) = match class {
            GateClass::Grouped => (
                SYN1201,
                format!(
                    "{n} register bits share {gates} new clock gates by their enable ({names})"
                ),
            ),
            GateClass::NoEnable => (
                SYN1203,
                format!("{n} register bits have no enable, so no gate stops their clock ({names})"),
            ),
            GateClass::BelowWidth => (
                SYN1204,
                format!(
                    "{n} register bits are in groups below {w} bits and share no gate ({names})"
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
            // The run-wide note of this class is `SYN1210`; the classes of the sharing by
            // implication have no code before that sharing exists and are never filled.
            GateClass::NoLibraryGate
            | GateClass::Implied
            | GateClass::ImplicationUndecided
            | GateClass::EqualUndecided => return None,
        };
        Some(
            Diagnostic::new(code, format!("module {module}: {text}")).with_payload(
                serde_json::json!({"module": module, "bits": n, "first": count.first}),
            ),
        )
    }

    fn finish_classes(&mut self, ir: &sc_bit::BitIr, per_module: Vec<(BModuleId, Counts, u32)>) {
        for (m, counts, gates) in per_module {
            if counts.0.is_empty() {
                continue;
            }
            let classes = counts
                .0
                .into_iter()
                .map(|(c, (bits, firsts))| {
                    let first = firsts
                        .0
                        .iter()
                        .map(|&(_, s)| ir.str(ir.seq_name(s)).to_owned())
                        .collect();
                    (c, ClassCount { bits, first })
                })
                .collect();
            self.report
                .classes
                .push((ir.module_name(m).to_owned(), classes));
            self.gates_by_module.push(gates);
        }
    }
}

impl Pass<BitSubject> for ClockGatePass<'_> {
    fn name(&self) -> &'static str {
        "clock_gate"
    }

    fn run(&mut self, subject: &mut BitSubject, _env: &mut Env) -> Result<(), Diagnostic> {
        self.report = GateReport::default();
        self.gates_by_module.clear();
        self.take_notes.clear();
        let mut record = GateRecord::default();
        let result = self.build(subject, &mut record);
        *self.record.lock().unwrap_or_else(PoisonError::into_inner) = record;
        result
    }
}

impl ClockGatePass<'_> {
    fn build(
        &mut self,
        subject: &mut BitSubject,
        record: &mut GateRecord,
    ) -> Result<(), Diagnostic> {
        let has_cell = self
            .lib
            .clock_gates()
            .iter()
            .any(|c| gate_shape(c).is_some());
        if has_cell {
            let (notes, takes) = take_clock_gates_with(&mut subject.ir, self.lib)?;
            self.take_notes = notes;
            self.report.rtl_gates_taken = u32::try_from(takes.len()).unwrap_or(u32::MAX);
            record.takes = takes;
        }
        let libs = subject.libs.clone();
        let ir = &subject.ir;

        // The registers of each module, in node order.
        let modules = ir.modules();
        let regs: Vec<Vec<NodeId>> = modules
            .iter()
            .map(|&m| {
                ir.nodes_of(m)
                    .into_iter()
                    .filter(|&n| matches!(ir.node_kind(n), NodeKind::Dff | NodeKind::Latch))
                    .collect()
            })
            .collect();

        // The look at each register: one task per chunk of one module.
        let chunks: Vec<(usize, &[NodeId])> = regs
            .iter()
            .enumerate()
            .flat_map(|(i, r)| r.chunks(CHUNK).map(move |c| (i, c)))
            .collect();
        let found: Vec<Vec<Found>> = if has_cell {
            try_map(&chunks, |_, &(_, c)| {
                Ok(c.iter()
                    .filter_map(|&n| key::look(ir, libs.as_deref(), n))
                    .collect())
            })?
        } else {
            // No gate cell: every bit is in one class, nothing is looked at.
            try_map(&chunks, |_, &(_, c)| {
                Ok(c.iter()
                    .filter_map(|&n| {
                        let s = ir.seq_of(n)?;
                        Some((n, s, Outcome::Class(GateClass::NoLibraryGate)))
                    })
                    .collect())
            })?
        };

        // Per module: the classes, and the keyed flops to group.
        let mut keyed: Vec<Vec<(Key, NodeId, SeqId)>> = vec![Vec::new(); modules.len()];
        let mut counts: Vec<Counts> = modules.iter().map(|_| Counts::default()).collect();
        for (&(mi, _), chunk) in chunks.iter().zip(found) {
            for (n, s, outcome) in chunk {
                match outcome {
                    Outcome::Class(c) => counts[mi].add(c, n, s),
                    Outcome::Key(k) => keyed[mi].push((k, n, s)),
                }
            }
        }

        // Groups, gates and the edits.
        let mut made = Made::default();
        let mut gates_of: Vec<u32> = vec![0; modules.len()];
        for (mi, &m) in modules.iter().enumerate() {
            gates_of[mi] = group_module(
                ir,
                m,
                &mut keyed[mi],
                self.opts.min_width as usize,
                &mut counts[mi],
                record,
                &mut made,
            );
        }
        let gate_count = made.gates;
        self.report.gated_bits = made.bits;
        self.report.gates = gate_count;
        self.report.groups = gate_count;

        let per_module: Vec<(BModuleId, Counts, u32)> = modules
            .iter()
            .copied()
            .zip(counts)
            .zip(gates_of)
            .map(|((m, c), g)| (m, c, g))
            .collect();
        self.finish_classes(ir, per_module);
        apply_ops(&mut subject.ir, &record.ops)
    }
}

/// The names of the elements of module `m`.
fn element_names(ir: &sc_bit::BitIr, m: BModuleId) -> BTreeSet<String> {
    ir.nodes_of(m)
        .into_iter()
        .filter_map(|n| ir.seq_of(n))
        .map(|s| ir.str(ir.seq_name(s)).to_owned())
        .collect()
}

/// What the grouping made so far, over all modules.
#[derive(Default)]
struct Made {
    /// The `Gate` ops.
    gates: u32,
    /// The `Or` ops.
    ors: u32,
    /// The register bits behind them.
    bits: u64,
}

/// Sorts the keyed flops of module `m` by `(key, node)`, cuts them into groups, and records a
/// gate (and an OR) for each group of at least `min_width` bits; the other bits are counted.
/// Returns the gates of the module.
fn group_module(
    ir: &sc_bit::BitIr,
    m: BModuleId,
    flops: &mut [(Key, NodeId, SeqId)],
    min_width: usize,
    counts: &mut Counts,
    record: &mut GateRecord,
    made: &mut Made,
) -> u32 {
    if flops.is_empty() {
        return 0;
    }
    sort_by(flops, |a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    let mut names: Option<BTreeSet<String>> = None;
    let mut start = 0;
    let mut index = 0u32;
    while start < flops.len() {
        let key = flops[start].0;
        let end = start + flops[start..].iter().take_while(|f| f.0 == key).count();
        let group = &flops[start..end];
        start = end;
        if group.len() < min_width {
            for &(_, n, s) in group {
                counts.add(GateClass::BelowWidth, n, s);
            }
            continue;
        }
        let taken = names.get_or_insert_with(|| element_names(ir, m));
        let mut name = format!("clock_gate_{index}");
        while taken.contains(&name) {
            name.push('_');
        }
        taken.insert(name.clone());
        index += 1;
        let en = match key.srst {
            Some(srst) => {
                record.ops.push(GateOp::Or {
                    m,
                    en: key.en,
                    srst,
                });
                made.ors += 1;
                GateEn::Or(made.ors - 1)
            }
            None => GateEn::Lit(key.en),
        };
        record.ops.push(GateOp::Gate {
            m,
            clk: key.clk,
            en,
            name,
            origin_of: group[0].1,
        });
        let gate = made.gates;
        made.gates += 1;
        for &(_, n, s) in group {
            counts.add(GateClass::Grouped, n, s);
            record.ops.push(GateOp::Move {
                seq: s,
                gate,
                keep_en: false,
                why: Why::Literal,
            });
        }
        made.bits += group.len() as u64;
    }
    index
}
