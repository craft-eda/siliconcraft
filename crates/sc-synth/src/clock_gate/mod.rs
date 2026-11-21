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
//!    the next change of `(module, key)`, so no group is split. Segments run in parallel: a
//!    group of at least `min_width` bits is a gate, the others are counted as `BelowWidth`.
//! 6. The gates are numbered in module order by one walk over the gated groups, which gives
//!    each its name and its record entries (the join of the segments).
//! 7. The edits are made by `record::apply_ops`: one OR node for a group whose synchronous
//!    control wins over its enable, one gate node per group, and one `set_dff_controls` for
//!    every moved flop.
//!
//! Serial parts, all in proportion to the work the pass does and not to the design: the walk of
//! step 6 (one step per gated group, one record entry per moved flop), the concatenation of the
//! chunk results (a copy of the keyed flops), the sums of steps 4 and 5 (one step per chunk) and
//! the node creation and the one write of the moved flops in step 7, which are serial because
//! the Bit IR is one arena whose node IDs follow creation order.
//!
//! Memory: one chunk in flight per thread holds at most `CHUNK` rows of work; every chunk keeps
//! its keyed flops (one entry of 40 bytes for each flop with a traced clock and an enable that
//! is not constant) until the sort, so the bound is threads times `CHUNK` rows plus one entry
//! per such flop of the design, plus the record (one entry per moved flop). Nothing is sized by
//! the node count of the design.

mod check;
mod key;
mod prove;
mod record;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::PoisonError;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::{BModuleId, NodeId, NodeKind, SeqId};
use sc_check::CheckOpts;
use sc_kernel::{Env, sort_by, try_map};

pub use check::ClockGateRefinement;
use record::apply_ops;
pub use record::{GateEn, GateOp, GateRecord, RelKind, Relation, SharedRecord, Why};

use crate::codes::{SYN0130, SYN1201, SYN1203, SYN1204, SYN1207, SYN1208, SYN1209, SYN1210};
use crate::map::gates::take_clock_gates_with;
use crate::map::seq::gate_shape;
use crate::matchlib::MatchLib;
use crate::runner::Pass;
use crate::sweep::BitSubject;
use key::{Key, Outcome, Trace};

/// The registers of one chunk of the parallel look.
const CHUNK: usize = 4096;

/// The most names a class reports.
const FIRST: usize = 5;

/// The options of the pass.
#[derive(Clone, Debug)]
pub struct ClockGateOpts {
    /// The fewest register bits of a group that get a gate (`synth.clock_gate.min_width`).
    pub min_width: u32,
    /// The settings of the re-proof of the self-check (its conflict budget).
    pub reproof: CheckOpts,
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

/// The class counts while they are built, by module (its ID) and class.
#[derive(Default)]
struct Counts(BTreeMap<(u32, GateClass), (u64, Firsts)>);

impl Counts {
    fn add(&mut self, module: u32, class: GateClass, node: NodeId, seq: SeqId) {
        let entry = self.0.entry((module, class)).or_default();
        entry.0 += 1;
        entry.1.add(node, seq);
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

/// The clock gate pass.
pub struct ClockGatePass<'a> {
    lib: &'a MatchLib,
    opts: ClockGateOpts,
    record: SharedRecord,
    /// What the last run did.
    pub report: GateReport,
    /// The new gates of each module of `report.classes`.
    gates_by_module: Vec<u32>,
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
        }
    }

    /// The record the refinement reads (shared, filled by `run`).
    #[must_use]
    pub fn record(&self) -> SharedRecord {
        self.record.clone()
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
        for (i, (module, classes)) in self.report.classes.iter().enumerate() {
            for (class, count) in classes {
                let gates = self.gates_by_module.get(i).copied().unwrap_or(0);
                if let Some(d) = self.class_note(module, *class, count, gates) {
                    out.push(d);
                }
            }
        }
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

impl Pass<BitSubject> for ClockGatePass<'_> {
    fn name(&self) -> &'static str {
        "clock_gate"
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.report = GateReport::default();
        self.gates_by_module.clear();
        let mut record = GateRecord::default();
        let result = self.build(subject, &mut record, &env.live);
        *self.record.lock().unwrap_or_else(PoisonError::into_inner) = record;
        result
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

/// A group of keyed flops that gets a gate: its place in the sorted array.
struct Gated {
    at: usize,
    len: usize,
}

/// Cuts the sorted flops into groups. Groups of at least `min_width` flops are returned, the
/// others are counted as `BelowWidth`; the flops of the gated groups are counted as `Grouped`.
fn cut_groups(flops: &[Keyed], base: usize, min_width: usize) -> (Vec<Gated>, Counts) {
    let mut gated = Vec::new();
    let mut counts = Counts::default();
    let mut start = 0;
    while start < flops.len() {
        let len = flops[start..].partition_point(|k| k.same_group(&flops[start]));
        let class = if len < min_width {
            GateClass::BelowWidth
        } else {
            gated.push(Gated {
                at: base + start,
                len,
            });
            GateClass::Grouped
        };
        for k in &flops[start..start + len] {
            counts.add(k.m, class, k.node, k.seq);
        }
        start += len;
    }
    (gated, counts)
}

impl ClockGatePass<'_> {
    #[allow(
        clippy::too_many_lines,
        reason = "one pass in phases: take, keys, group, apply"
    )]
    fn build(
        &mut self,
        subject: &mut BitSubject,
        record: &mut GateRecord,
        live: &Live,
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
        let min_width = self.opts.min_width as usize;
        let cut = try_map(&segments, |_, &(a, b)| {
            Ok(cut_groups(&keyed[a..b], a, min_width))
        })?;

        // The join: gates are numbered in module order, one step per gated group.
        let mut gates: BTreeMap<u32, u32> = BTreeMap::new();
        let mut ors = 0u32;
        let mut gate_count = 0u32;
        for (gated, c) in cut {
            counts.merge(c);
            for g in gated {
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
                record
                    .ops
                    .extend(keyed[g.at..g.at + g.len].iter().map(|k| GateOp::Move {
                        seq: k.seq,
                        gate: gate_count,
                        keep_en: false,
                        why: Why::Literal,
                    }));
                gate_count += 1;
                self.report.gated_bits += g.len as u64;
            }
        }
        self.report.gates = gate_count;
        self.report.groups = gate_count;
        self.finish_classes(ir, counts, &gates);
        drop(group);
        let _apply = live.phase("apply");
        apply_ops(&mut subject.ir, &record.ops)
    }
}

/// The first names a note of [`enables_kept_for_gating`] gives.
const NAMES: usize = 5;

/// One `SYN0130` note per module (module order) for the flop bits whose enable the lowering
/// keeps on the flop only because a clock gate can carry it: no usable flop of `lib` has an
/// enable pin together with the asynchronous controls of the flop. The map builds such an
/// enable as logic in front of the data pin, after the logic optimisation. The count does not
/// include the enable that stays with a synchronous reset that wins over it.
///
/// Cost: one pass over the element rows.
#[must_use]
pub fn enables_kept_for_gating(ir: &sc_bit::BitIr, lib: &MatchLib) -> Vec<Diagnostic> {
    let plain = crate::map::seq::carriers(lib);
    let mut by_module: BTreeMap<u32, (u64, Vec<String>)> = BTreeMap::new();
    for i in 0..ir.seq_count() {
        let seq = SeqId::new(i);
        let Some((m, n)) = ir.seq_live(seq) else {
            continue;
        };
        if ir.node_kind(n) != NodeKind::Dff {
            continue;
        }
        let info = ir.seq_info(seq);
        if info.en.is_none() {
            continue;
        }
        let (clear, preset) = match info.async_ctrl {
            Some((_, sc_bit::SetReset::Reset)) => (true, false),
            Some((_, sc_bit::SetReset::Set)) => (false, true),
            None => (false, false),
        };
        if plain.enable(clear, preset) {
            continue;
        }
        let e = by_module.entry(m.raw()).or_default();
        e.0 += 1;
        if e.1.len() < NAMES {
            e.1.push(ir.str(ir.seq_name(seq)).to_owned());
        }
    }
    by_module
        .into_iter()
        .map(|(m, (bits, first))| {
            let module = ir.module_name(BModuleId::new(m)).to_owned();
            let names = first.join(", ");
            let names = if bits > first.len() as u64 {
                format!("{names}, ...")
            } else {
                names
            };
            Diagnostic::new(
                SYN0130,
                format!(
                    "module {module}: {bits} register bits keep their enable on the flop for clock gating, and no library flop carries it, so the mapping builds it as logic in front of the data pin ({names})"
                ),
            )
            .with_payload(serde_json::json!({"module": module, "bits": bits, "first": first}))
        })
        .collect()
}
