//! The replay: the sampled values of the ports and registers in, the counts of every simulated
//! net out.
//!
//! # Evaluation
//!
//! The trace is sampled at the rising edge of the clock ([`craft_wave::Wave::sample`]): the sample of
//! a cycle holds the value each bit had just before the edge, the value a flop captures, so for
//! a port it is the value the logic settled to in that cycle and for a flop output it is the
//! state that held in that cycle. Cycles then do not depend on each other: a net holds `64 x W`
//! cycles in `W` words, the graph is evaluated once per block of cycles with zero delay, level by
//! level, in parallel by cost (`craft_sim`), and the toggles and the time at 1 of every net are
//! counted with the last cycle of the block before as the carry (`craft_sim::Counts`). A toggle is a
//! change of the value of a net from one cycle to the next; the first cycle is none. There is no
//! glitch: a net that changes twice inside a cycle (a hazard) counts none, as a net that settles
//! to the same value counts none. A sample at X, Z or with no value takes the value of the cycle
//! before (a signal that did not change), and 0 in the first cycle; the bits and the counts are
//! reported (`RPL0010`).
//!
//! # Memory and parallelism
//!
//! The bound, in bytes ([`memory_bound`]): per net [`NET_BYTES`] (the tables of the plan), per node
//! [`NODE_BYTES`] (graph, counts, sources) and `8 x W` (the values of one block), the bytes of the
//! counts of the cells (the statuses of the parts, and per counted instance its variables and
//! counters, known from the library and the instances), per trace bit under the scope
//! [`BIT_BYTES`] (names and keys), per sampled bit `21 + 32 x W` (the sampler's state and its two
//! planes, `craft_wave::sample`), the budget `G` of the sampler's groups (the unpacked chains of the
//! runs of an FST section it holds, `craft_wave::SampleOptions::group_bytes`), and per thread the
//! scratch of a task of the counts (`8 x W` bytes per operation of the largest program, and a
//! zero row). The replay gives `G` to the sampler, so the bound and the sampler use the same
//! number. `G` starts at the sampler's default, `threads x` [`GROUP_BYTES`], and `W` at
//! [`DEFAULT_WORDS`]; while the bound is above [`Params::memory`], `G` is halved down to
//! [`MIN_GROUP_BYTES`], then `W` down to 1 ([`fit`]). So the term of the sampler does not grow
//! with the pool when the memory is short. A bound above the limit at `W` = 1 and `G` =
//! [`MIN_GROUP_BYTES`] is `RPL0009`, raised as soon as the plan knows the sizes, before the
//! graph is allocated. The sampler delivers the bits of a block in chunks,
//! in order; the inputs of a chunk are copied into their rows in parallel (the rows of the
//! inputs are the first rows of the graph, in the order of the sample bits) and the graph is
//! evaluated when the next block starts. The evaluation and the counting are parallel and equal
//! at any thread count and any `W`.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use craft_api::diag::Diagnostic;
use craft_kernel::for_chunks_mut;
use craft_sim::{Counts, Values};
use craft_wave::sample::GROUP_BYTES;
use craft_wave::{Edge, SampleOptions, SampleReport, Wave};

use crate::codes::{
    RPL0006, RPL0007, RPL0008, RPL0009, RPL0010, RPL0012, RPL0013, RPL0017, RPL0018, RPL0019,
    RPL0020, RPL0021, RPL0022, RPL0023, RPL0024,
};
use crate::counted::Counters;
use crate::mapping::{Mapping, map_names};
use crate::netlist::{NONE, Netlist};
use crate::plan::{Matches, NET_BYTES, NODE_BYTES, Plan, Sizes};
use crate::trace::{BIT_BYTES, Trace, bit_toggles, read_trace};

/// The words per net of a block when the memory allows: the measured default of the kernel (the
/// page `design/frontend-and-synthesis/simulation-kernel`).
pub const DEFAULT_WORDS: usize = 16;

/// The memory of a replay, in bytes, above which `W` is lowered (`memory_mb` of the command).
pub const DEFAULT_MEMORY: usize = 1 << 30;

/// The state of the sampler per sampled bit, in bytes, and per word of a block (`craft_wave::sample`).
const SAMPLER_BIT_BYTES: u64 = 21;
const SAMPLER_WORD_BYTES: u64 = 32;

/// The smallest budget of the sampler's groups, in bytes: the budget of one thread of the
/// sampler (`craft_wave::sample::GROUP_BYTES`).
pub const MIN_GROUP_BYTES: u64 = GROUP_BYTES as u64;

/// The rows of the inputs one task copies.
const COPY_ROWS: usize = 256;

/// What a replay is asked to do.
#[derive(Clone, Debug)]
pub struct Params<'a> {
    /// The scope of the trace whose subtree is the top module (`/` between names).
    pub scope: &'a str,
    /// The clock: the name of a one-bit signal in the scope and of the clock port of the top
    /// module.
    pub clock: &'a str,
    /// The first time of an edge to sample, in ticks (default 0).
    pub begin: Option<u64>,
    /// The last time of an edge to sample (default the end of the file).
    pub end: Option<u64>,
    /// The words per net of a block; `None` is [`DEFAULT_WORDS`] lowered to fit `memory`.
    pub words: Option<usize>,
    /// The bytes the whole replay may take ([`memory_bound`]).
    pub memory: usize,
    /// Count the leakage states and internal power groups of the cells: the counters and the
    /// programs of the counted instances are then evaluated after each block.
    pub counts: bool,
    /// The bits of a sampler chunk; 0 is the sampler's default. A small value cuts a small trace
    /// into several chunks, for tests.
    pub chunk_bits: usize,
}

impl<'a> Params<'a> {
    /// The parameters of a replay of `scope` on `clock` over the whole trace.
    #[must_use]
    pub fn new(scope: &'a str, clock: &'a str) -> Self {
        Params {
            scope,
            clock,
            begin: None,
            end: None,
            words: None,
            memory: DEFAULT_MEMORY,
            counts: true,
            chunk_bits: 0,
        }
    }
}

/// What the bound on the memory of a replay is made of, besides the words per net.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sizing {
    /// The nets of the top module.
    pub nets: u64,
    /// The nodes of the graph.
    pub nodes: u64,
    /// The bytes of the counts of the cells ([`crate::plan::Sizes::count_bytes`]).
    pub count_bytes: u64,
    /// The most operations in the program of a counted instance.
    pub max_ops: u64,
    /// The bits of the trace under the scope.
    pub trace_bits: u64,
    /// The bits the sampler reads.
    pub sampled: u64,
    /// The pool.
    pub threads: u64,
}

/// The bound on the memory of a replay, in bytes, for `words` words per net and a budget of
/// `group` bytes for the sampler's groups (see the module documentation).
#[must_use]
pub fn memory_bound(s: &Sizing, words: u64, group: u64) -> u64 {
    s.nets
        .saturating_mul(NET_BYTES)
        .saturating_add(s.nodes.saturating_mul(NODE_BYTES + 8 * words))
        .saturating_add(s.count_bytes)
        .saturating_add(s.trace_bits.saturating_mul(BIT_BYTES))
        .saturating_add(
            s.sampled
                .saturating_mul(SAMPLER_BIT_BYTES + SAMPLER_WORD_BYTES * words),
        )
        .saturating_add(group)
        .saturating_add(s.threads.saturating_mul(8 * words * (s.max_ops + 1)))
}

/// The words per net and the budget of the sampler's groups of a replay under `limit` bytes:
/// `words` (or [`DEFAULT_WORDS`] when `None`) and the sampler's default budget, `threads x`
/// [`GROUP_BYTES`]. While the bound is above the limit, the budget is halved down to
/// [`MIN_GROUP_BYTES`], then the words asked for by `None` down to 1. The result may still be
/// above the limit; the caller checks it (`RPL0009`).
#[must_use]
pub fn fit(s: &Sizing, words: Option<usize>, limit: u64) -> (usize, u64) {
    let mut group = s.threads.max(1).saturating_mul(MIN_GROUP_BYTES);
    let mut w = words.unwrap_or(DEFAULT_WORDS).max(1);
    while group > MIN_GROUP_BYTES && memory_bound(s, w as u64, group) > limit {
        group = (group / 2).max(MIN_GROUP_BYTES);
    }
    if words.is_none() {
        while w > 1 && memory_bound(s, w as u64, group) > limit {
            w /= 2;
        }
    }
    (w, group)
}

/// The samples at X, Z or with no value, and what they took.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unknown {
    /// The trace bits with at least one such sample.
    pub bits: usize,
    /// The samples (bit and cycle).
    pub samples: u64,
    /// The samples in the first cycle of the run, which have no cycle before and are 0.
    pub first_cycle: u64,
    /// The first of the bits, by trace name.
    pub first: Vec<String>,
}

/// The result of a replay.
pub struct Replay {
    /// The pairing of the flops and ports with the trace.
    pub mapping: Mapping,
    /// The trace bits.
    pub trace: Trace,
    /// The graph and the class of every net.
    pub plan: Plan,
    /// The counts of every node of the graph, by slot.
    pub counts: Counts,
    /// The counters of the cells.
    pub counters: Counters,
    /// The nets of the clock port, sorted (positions in [`Netlist::nets`]).
    pub clock_nets: Vec<u32>,
    /// The cycles replayed.
    pub cycles: u64,
    /// The words per net of a block.
    pub words: usize,
    /// The budget of the sampler's groups, in bytes ([`fit`]).
    pub group_bytes: u64,
    /// The bound on the memory of the replay at those words and that budget, in bytes.
    pub bound: u64,
    /// The sampling report of the trace (edges).
    pub report: SampleReport,
    /// The samples at X or Z.
    pub unknown: Unknown,
    /// The time of the first edge, in ticks.
    pub first_edge: u64,
    /// The time of the last edge, in ticks.
    pub last_edge: u64,
    /// The ticks of one cycle: the time from the first to the last edge over the cycles between.
    pub period_ticks: f64,
    /// The tick of the trace in femtoseconds.
    pub tick_fs: u64,
}

/// The toggles and the cycles at 1 of a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetCount {
    /// The cycles whose value differs from the cycle before.
    pub toggles: u64,
    /// The cycles at 1.
    pub ones: u64,
    /// The value of the last cycle.
    pub last: bool,
}

impl Replay {
    /// The counts of the net at position `n` of the netlist, `None` when it is not simulated.
    #[must_use]
    pub fn net(&self, n: usize) -> Option<NetCount> {
        let s = *self.plan.slot.get(n)?;
        if s == NONE {
            return None;
        }
        let c = self.counts.row(s as usize);
        Some(NetCount {
            toggles: c.toggles,
            ones: c.ones,
            last: c.last_value() == Some(true),
        })
    }

    /// The duration of the replay in ticks: the cycles times the period.
    #[must_use]
    pub fn duration_ticks(&self) -> f64 {
        #[allow(clippy::cast_precision_loss, reason = "cycles are far below 2^52")]
        let c = self.cycles as f64;
        c * self.period_ticks
    }

    /// The share of the nets of the top module that are simulated, from 0 to 1.
    #[must_use]
    pub fn simulated_share(&self) -> f64 {
        #[allow(
            clippy::cast_precision_loss,
            reason = "counts of nets are far below 2^52"
        )]
        let (s, n) = (
            self.plan.folds[0].count as f64,
            self.plan.class.len() as f64,
        );
        s / n.max(1.0)
    }

    /// The diagnostics of the run, in the order of the report: the trace, the netlist, the
    /// pairing of flops and ports, the classes of the nets, the samples at X or Z and the
    /// sampler's. Every non-empty class has its code with the count and the first names.
    #[must_use]
    pub fn diagnostics(&self, nl: &Netlist<'_>) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let class = |code, c: &crate::mapping::Class, what: &str| {
            (c.n > 0).then(|| {
                Diagnostic::new(
                    code,
                    format!("{} {what}; the first: {}", c.n, c.first.join(", ")),
                )
            })
        };
        out.extend(class(
            RPL0022,
            &self.trace.unnamed,
            "bits of the trace have a name that does not start with the scope and are left out",
        ));
        out.extend(class(
            RPL0023,
            &self.trace.unpacked,
            "bits are elements of an unpacked array, read as `name[element][bit]`",
        ));
        out.extend(class(
            RPL0024,
            &nl.unknown_pins,
            "pins of instances are no pin of their library cell and are not read",
        ));
        out.extend(self.mapping.diagnostics());
        out.extend(self.plan.diagnostics(nl));
        let c = self.counted_report(nl);
        let names = |first: &[u32]| {
            first
                .iter()
                .map(|&k| nl.inst_name(k as usize))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if c.multi > 0 {
            out.push(Diagnostic::new(
                crate::codes::RPL0055,
                format!(
                    "{} of {} output changes of counted cells had more than one decisive pin in \
                     the cycle ({:.2} percent), so their energy was shared equally over the \
                     decisive pins; the first cells: {}",
                    c.multi,
                    c.changes,
                    100.0 * share(c.multi, c.changes),
                    names(&c.multi_first)
                ),
            ));
        }
        if c.unmatched > 0 {
            out.push(Diagnostic::new(
                crate::codes::RPL0056,
                format!(
                    "{} output changes had no internal power group that applies (no group with \
                     a decisive pin as related pin whose condition holds, and no default group): \
                     they give no internal power; the first cells: {}",
                    c.unmatched,
                    names(&c.unmatched_first)
                ),
            ));
        }
        if c.asynchronous > 0 {
            out.push(Diagnostic::new(
                crate::codes::RPL0059,
                format!(
                    "{} output changes of sequential cells came in a cycle where an asynchronous \
                     clear or preset held, now or in the cycle before: they are counted apart and \
                     give no internal power; the first cells: {}",
                    c.asynchronous,
                    names(&c.asynchronous_first)
                ),
            ));
        }
        if self.unknown.bits > 0 {
            out.push(Diagnostic::new(
                RPL0010,
                format!(
                    "{} sampled bits had {} samples at X, Z or with no value; each took the value \
                     of the cycle before, and {} in the first cycle, which has none, took 0; the \
                     first bits: {}",
                    self.unknown.bits,
                    self.unknown.samples,
                    self.unknown.first_cycle,
                    self.unknown.first.join(", ")
                ),
            ));
        }
        out.extend(self.report.diagnostics.iter().cloned());
        out
    }

    /// The check of the share of simulated nets: the error when it is below `min`, the warning
    /// when it is below one half and there is no minimum.
    ///
    /// # Errors
    /// `RPL0019` for a share below `min`.
    pub fn check_share(&self, min: Option<f64>) -> Result<Option<Diagnostic>, Diagnostic> {
        let share = self.simulated_share();
        let by_class: Vec<String> = crate::plan::NetClass::ALL
            .iter()
            .zip(&self.plan.folds)
            .filter(|(_, f)| f.count > 0)
            .map(|(c, f)| format!("{} {}", f.count, c.name()))
            .collect();
        let text = format!(
            "{} of {} nets ({:.1} percent) are simulated; by class: {}",
            self.plan.folds[0].count,
            self.plan.class.len(),
            100.0 * share,
            by_class.join(", ")
        );
        match min {
            Some(m) if share < m => Err(Diagnostic::new(
                RPL0019,
                format!("{text}, below the minimum of {:.1} percent", 100.0 * m),
            )),
            None if share < 0.5 => Ok(Some(Diagnostic::new(
                RPL0020,
                format!(
                    "{text}, and no `min_simulated_share` was given; the other nets take \
                     propagation from the simulated ones"
                ),
            ))),
            _ => Ok(None),
        }
    }
}

/// `part` over `whole` as a number from 0 to 1 (0 when there is no whole).
#[allow(
    clippy::cast_precision_loss,
    reason = "counts of changes are far below 2^52"
)]
fn share(part: u64, whole: u64) -> f64 {
    part as f64 / whole.max(1) as f64
}

/// The check of `min_simulated_share` itself.
///
/// # Errors
/// `RPL0021` for a number outside 0 to 1.
pub fn check_min_share(min: Option<f64>) -> Result<(), Diagnostic> {
    match min {
        Some(m) if !(0.0..=1.0).contains(&m) => Err(Diagnostic::new(
            RPL0021,
            format!("`min_simulated_share` is {m}, which is no number from 0 to 1"),
        )),
        _ => Ok(()),
    }
}

/// One tick in femtoseconds, `None` for a file without a time scale or one that is no whole
/// number of femtoseconds.
fn tick_fs(wave: &Wave) -> Option<u64> {
    let ts = wave.timescale()?;
    let e = u32::try_from(i32::from(ts.exponent) + 15).ok()?;
    10u64
        .checked_pow(e)?
        .checked_mul(u64::from(ts.factor))
        .filter(|v| *v > 0)
}

/// The values of one row after the samples at X or Z took the value of the cycle before: `val`
/// holds the sampled values, `unk` the unknown plane, `prev` the value of the cycle before the
/// block (`None` at the start of the run, where an unknown sample is 0). Returns the unknown
/// samples, how many of them are in the first cycle with no value before, and the value of
/// the last of the `cycles` cycles.
fn fill_row(
    row: &mut [u64],
    val: &[u64],
    unk: &[u64],
    prev: Option<bool>,
    cycles: usize,
) -> (u64, u64, bool) {
    let (mut n, mut first) = (0u64, 0u64);
    let mut carry = prev;
    for (w, (r, (&v, &u))) in row.iter_mut().zip(val.iter().zip(unk)).enumerate() {
        let mut x = v & !u;
        let mut m = u;
        n += u64::from(m.count_ones());
        while m != 0 {
            let c = m.trailing_zeros();
            m &= m - 1;
            let before = if c == 0 {
                carry
            } else {
                Some(x >> (c - 1) & 1 == 1)
            };
            match before {
                Some(true) => x |= 1 << c,
                Some(false) => {}
                None => first += 1,
            }
        }
        *r = x;
        // Words past the last cycle hold no cycle: the carry stays.
        if let Some(rest) = cycles.checked_sub(w * 64).filter(|r| *r > 0) {
            carry = Some(x >> (rest.min(64) - 1) & 1 == 1);
        }
    }
    (n, first, carry.unwrap_or(false))
}

/// The state of the evaluation of the blocks.
struct Run<'p> {
    plan: &'p Plan,
    values: Values,
    counts: Counts,
    counters: Counters,
    /// The inputs as (slot, sample bit), sorted by sample bit.
    inputs: Vec<(u32, u32)>,
    /// The inputs are in consecutive rows in the order of `inputs` (the parallel copy).
    contiguous: bool,
    words: usize,
    first_cycle: Option<u64>,
    cycles: usize,
    /// Per input: the value of the cycle before the block, the unknown samples, and the ones in
    /// the first cycle.
    prev: Vec<AtomicU8>,
    unknown: Vec<AtomicU64>,
    first_unknown: Vec<AtomicU64>,
}

impl Run<'_> {
    fn flush(&mut self) {
        if self.first_cycle.is_none() {
            return;
        }
        // The row of the clock changes: 1 in every cycle but the first of the run.
        let tick = self.values.row_mut(self.plan.tick as usize);
        tick.fill(u64::MAX);
        if self.first_cycle == Some(0) {
            tick[0] &= !1;
        }
        self.plan.graph.evaluate(&mut self.values);
        self.counts.add(&self.values, self.cycles);
        // The counters read the block before the carry moves on.
        self.counters
            .add_block(self.plan, &self.values, self.cycles);
        self.values.finish_block(self.cycles);
        self.first_cycle = None;
    }

    fn block(&mut self, b: &craft_wave::SampleBlock) {
        if self.first_cycle != Some(b.first_cycle) {
            self.flush();
            self.first_cycle = Some(b.first_cycle);
        }
        self.cycles = b.cycles;
        let w = self.words;
        let (lo, hi) = (
            u32::try_from(b.first_bit).unwrap_or(u32::MAX),
            u32::try_from(b.first_bit + b.bits).unwrap_or(u32::MAX),
        );
        let a = self.inputs.partition_point(|&(_, s)| s < lo);
        let z = self.inputs.partition_point(|&(_, s)| s < hi);
        if a == z {
            return;
        }
        let first = b.first_cycle == 0;
        let one = |idx: usize, row: &mut [u64], s: u32, cycles: usize| {
            let k = (s - lo) as usize * w;
            let prev = if first {
                None
            } else {
                Some(self.prev[idx].load(Ordering::Relaxed) == 1)
            };
            let (n, f, last) =
                fill_row(row, &b.value[k..k + w], &b.unknown[k..k + w], prev, cycles);
            self.prev[idx].store(u8::from(last), Ordering::Relaxed);
            if n > 0 {
                self.unknown[idx].fetch_add(n, Ordering::Relaxed);
                self.first_unknown[idx].fetch_add(f, Ordering::Relaxed);
            }
        };
        let cycles = b.cycles;
        if self.contiguous {
            let from = self.inputs[a].0 as usize;
            let to = self.inputs[z - 1].0 as usize + 1;
            let inputs = &self.inputs;
            let rows = &mut self.values.as_mut_slice()[from * w..to * w];
            for_chunks_mut(rows, COPY_ROWS * w, |start, chunk| {
                let r0 = start / w;
                for (r, row) in chunk.chunks_mut(w).enumerate() {
                    let idx = a + r0 + r;
                    one(idx, row, inputs[idx].1, cycles);
                }
            });
        } else {
            for idx in a..z {
                let slot = self.inputs[idx].0 as usize;
                let s = self.inputs[idx].1;
                one(idx, self.values.row_mut(slot), s, cycles);
            }
        }
    }
}

/// The allocation error of the values or the counts.
fn no_memory(what: &str, bytes: u64, e: &std::collections::TryReserveError) -> Diagnostic {
    Diagnostic::new(
        RPL0013,
        format!("the allocator refused {bytes} bytes for the {what} of the replay: {e}"),
    )
}

/// Replays `wave` on the netlist `nl`: reads the trace below the scope, pairs the ports and
/// flops, builds the graph, evaluates every block of cycles and counts.
///
/// # Errors
/// The errors of the reader (`WAV01xx`), `RPL0014` for a clock that is no input port of the top
/// module, `RPL0006` for a clock that is not in the trace, `RPL0008` for a trace without a usable
/// time scale, `RPL0017` for a trace that gives no input, `RPL0007` and `RPL0018` for a window with
/// fewer than two cycles, `RPL0005`, `RPL0011` and `RPL0012` for a graph the kernel refuses or a
/// broken rule, and `RPL0009` and `RPL0013` for a replay that does not fit the memory.
#[allow(
    clippy::too_many_lines,
    reason = "the steps of one replay in the order they happen"
)]
pub fn replay(nl: &Netlist<'_>, wave: &Wave, p: &Params<'_>) -> Result<Replay, Diagnostic> {
    let mut clock_nets = nl.clock_nets(p.clock)?;
    clock_nets.sort_unstable();
    clock_nets.dedup();
    let tick = tick_fs(wave).ok_or_else(|| {
        Diagnostic::new(
            RPL0008,
            format!(
                "the trace {} has no usable time scale, so the cycles have no duration",
                wave.path().display()
            ),
        )
    })?;
    // The clock variable: a one-bit signal of that name directly in the scope.
    let prefix = if p.scope.is_empty() {
        String::new()
    } else {
        format!(
            "{}.",
            craft_core::hier_name::respell(
                craft_core::hier_name::Form::Flat,
                craft_core::hier_name::Form::Sdc('.'),
                p.scope,
            )
        )
    };
    let want = format!("{prefix}{}", p.clock);
    let scope_vars = wave.select_scope(p.scope)?;
    let clock = scope_vars
        .iter()
        .copied()
        .find(|&v| wave.full_file_name(v) == want && wave.vars()[v].width() == 1)
        .ok_or_else(|| {
            Diagnostic::new(
                RPL0006,
                format!(
                    "the trace has no one-bit signal `{want}`: the clock is a signal directly \
                     in the scope, named as the clock port of the top module"
                ),
            )
        })?;
    let trace = read_trace(wave, p.scope)?;
    let nets = nl.nets.len() as u64;
    let threads = craft_kernel::threads() as u64;
    let limit = p.memory as u64;
    // Refuse early what cannot fit even if every net were a node and W were 1.
    let sizing = Sizing {
        nets,
        nodes: nets,
        trace_bits: trace.bits.len() as u64,
        threads,
        ..Sizing::default()
    };
    let floor = memory_bound(&sizing, 1, MIN_GROUP_BYTES);
    if floor > limit {
        return Err(over_limit(nets, nets, floor, limit));
    }
    let mut mapping = map_names(
        &nl.flop_names(),
        &nl.other_seq(),
        &nl.port_names(),
        &trace.bits,
    );
    let toggles = bit_toggles(wave, &trace.bits, &mapping.pending, p.begin, p.end)?;
    mapping.split_unpaired(&trace.bits, &toggles);

    let to_u32 = |v: usize| u32::try_from(v).unwrap_or(NONE);
    let matches = Matches {
        flops: mapping
            .pairs
            .iter()
            .map(|&(f, b)| (to_u32(f), to_u32(b)))
            .collect(),
        ports: mapping
            .port_pairs
            .iter()
            .map(|&(f, b)| (to_u32(f), to_u32(b)))
            .collect(),
        no_counts: !p.counts,
    };
    // The plan checks the bound once it knows the nodes and the counts, before it allocates the
    // graph: a replay that does not fit stops there.
    let check = |z: Sizes| -> Result<(), Diagnostic> {
        let s = Sizing {
            nodes: z.nodes,
            count_bytes: z.count_bytes,
            max_ops: z.max_ops,
            ..sizing
        };
        let bound = memory_bound(&s, 1, MIN_GROUP_BYTES);
        if bound > limit {
            return Err(over_limit(nets, z.nodes, bound, limit));
        }
        Ok(())
    };
    let plan = Plan::new(nl, p.clock, &matches, &check)?;
    if plan.inputs.is_empty() {
        return Err(Diagnostic::new(
            RPL0017,
            format!(
                "no port and no flop of the netlist is paired with a bit of the trace ({} bits \
                 under the scope `{}`, {} port bits): nothing is replayed",
                trace.bits.len(),
                p.scope,
                nl.ports.len()
            ),
        ));
    }

    // The variables to sample, and the sample bit of every trace bit that is an input.
    let mut vars: Vec<usize> = plan
        .inputs
        .iter()
        .map(|&(_, bit)| trace.bits[bit as usize].var)
        .collect();
    vars.sort_unstable();
    vars.dedup();
    let mut start_of: Vec<(usize, u32)> = Vec::with_capacity(vars.len());
    let mut total_bits = 0u32;
    for &v in &vars {
        start_of.push((v, total_bits));
        total_bits = total_bits.saturating_add(wave.vars()[v].width());
    }
    let mut inputs: Vec<(u32, u32, u32)> = plan
        .inputs
        .iter()
        .map(|&(slot, bit)| {
            let b = &trace.bits[bit as usize];
            let at = start_of
                .binary_search_by_key(&b.var, |x| x.0)
                .map_or(0, |i| start_of[i].1);
            (slot, at + b.position, bit)
        })
        .collect();
    inputs.sort_by_key(|&(_, s, _)| s);

    // The budget of the sampler's groups, then W, lowered until the bound fits the limit; a bound
    // over the limit at the smallest of both is an error.
    let nodes = plan.graph.len().max(1) as u64;
    let sizing = Sizing {
        nodes,
        count_bytes: plan.sizes.count_bytes,
        max_ops: plan.sizes.max_ops,
        sampled: u64::from(total_bits),
        ..sizing
    };
    let (words, group) = fit(&sizing, p.words, limit);
    let bound = memory_bound(&sizing, words as u64, group);
    if bound > limit {
        return Err(over_limit(nets, nodes, bound, limit));
    }
    let values = Values::try_new(&plan.graph, words)
        .map_err(|e| no_memory("values", nodes.saturating_mul(8 * words as u64), &e))?;
    let counts = Counts::try_new(plan.graph.len())
        .map_err(|e| no_memory("counts", nodes.saturating_mul(24), &e))?;
    let counters = Counters::try_new(&plan, words).map_err(|e| {
        no_memory(
            "counters of the cells",
            8 * u64::from(plan.counted.cnt_off.last().copied().unwrap_or(0)),
            &e,
        )
    })?;
    let contiguous = inputs.windows(2).all(|w| w[1].0 == w[0].0 + 1)
        && inputs
            .first()
            .is_some_and(|f| (f.0 as usize) < plan.graph.len());
    let in_bit: Vec<u32> = inputs.iter().map(|i| i.2).collect();
    let n_in = inputs.len();
    let mut run = Run {
        plan: &plan,
        counts,
        counters,
        values,
        inputs: inputs.iter().map(|&(slot, s, _)| (slot, s)).collect(),
        contiguous,
        words,
        first_cycle: None,
        cycles: 0,
        prev: (0..n_in).map(|_| AtomicU8::new(0)).collect(),
        unknown: (0..n_in).map(|_| AtomicU64::new(0)).collect(),
        first_unknown: (0..n_in).map(|_| AtomicU64::new(0)).collect(),
    };
    let opts = SampleOptions {
        clock,
        edge: Edge::Rising,
        words,
        begin: p.begin,
        end: p.end,
        chunk_bits: p.chunk_bits,
        group_bytes: usize::try_from(group).unwrap_or(usize::MAX),
    };
    let report = wave.sample(&vars, &opts, |b| run.block(b))?;
    run.flush();
    if report.cycles == 0 {
        return Err(Diagnostic::new(
            RPL0007,
            format!("the window has no rising edge of `{want}`, so there is no cycle to replay"),
        ));
    }
    if report.cycles < 2 {
        return Err(Diagnostic::new(
            RPL0018,
            format!(
                "the window has one rising edge of `{want}`, so the period of the clock and the \
                 duration of the replay are unknown"
            ),
        ));
    }
    let unknown = unknown_report(&run, &in_bit, &trace);
    let Run {
        counts, counters, ..
    } = run;
    let (first_edge, last_edge) = (
        report.first_edge.ok_or_else(|| {
            Diagnostic::new(
                RPL0012,
                "a sampling with cycles has no first edge".to_owned(),
            )
        })?,
        report.last_edge,
    );
    #[allow(
        clippy::cast_precision_loss,
        reason = "ticks and cycles are far below 2^52"
    )]
    let period_ticks = (last_edge - first_edge) as f64 / (report.cycles - 1) as f64;
    Ok(Replay {
        mapping,
        trace,
        plan,
        counts,
        counters,
        clock_nets,
        cycles: report.cycles,
        words,
        group_bytes: group,
        bound,
        first_edge,
        last_edge,
        period_ticks,
        tick_fs: tick,
        unknown,
        report,
    })
}

/// The bits whose samples were X or Z, by trace bit (flops that share a bit count once).
fn unknown_report(run: &Run<'_>, in_bit: &[u32], trace: &Trace) -> Unknown {
    let mut bits: Vec<u32> = Vec::new();
    let (mut samples, mut first_cycle) = (0u64, 0u64);
    for (idx, &bit) in in_bit.iter().enumerate() {
        let n = run.unknown[idx].load(Ordering::Relaxed);
        if n > 0 {
            bits.push(bit);
            samples += n;
            first_cycle += run.first_unknown[idx].load(Ordering::Relaxed);
        }
    }
    bits.sort_unstable();
    bits.dedup();
    Unknown {
        bits: bits.len(),
        samples,
        first_cycle,
        first: bits
            .iter()
            .take(crate::mapping::FIRST)
            .map(|&b| trace.bits[b as usize].name.clone())
            .collect(),
    }
}

fn over_limit(nets: u64, nodes: u64, bound: u64, limit: u64) -> Diagnostic {
    Diagnostic::new(
        RPL0009,
        format!(
            "the replay of {nets} nets and {nodes} nodes needs {bound} bytes even for one word per \
             net and {MIN_GROUP_BYTES} bytes for the sampler's groups, above the limit of {limit} \
             bytes (`memory_mb`)"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_MEMORY, DEFAULT_WORDS, MIN_GROUP_BYTES, Sizing, check_min_share, fill_row, fit,
        memory_bound,
    };

    #[test]
    fn an_unknown_sample_takes_the_value_of_the_cycle_before() {
        // Cycles 0..8: 1 1 x 0 x x 1 x with x at 2, 4, 5, 7.
        let val = [0b0100_0011u64];
        let unk = [0b1011_0100u64];
        let mut row = [0u64];
        let (n, first, last) = fill_row(&mut row, &val, &unk, Some(false), 8);
        assert_eq!((n, first, last), (4, 0, true));
        // 1 1 [1] 0 [0] [0] 1 [1], from cycle 0 up
        assert_eq!(row[0], 0b1100_0111);
        // With no value before, an unknown first cycle is 0 and counted.
        let (n, first, _) = fill_row(&mut row, &[0], &[1], None, 4);
        assert_eq!((n, first), (1, 1));
        assert_eq!(row[0], 0);
        // The carry crosses the word: the last cycle of word 0 is 1, so the unknown first
        // cycle of word 1 is 1.
        let mut row = [0u64; 2];
        let (_, _, last) = fill_row(&mut row, &[1 << 63, 0], &[0, 1], Some(false), 65);
        assert!(last);
        assert_eq!(row, [1 << 63, 1]);
    }

    #[test]
    fn the_bound_adds_the_tables_the_values_the_counts_and_the_sampler() {
        // 10 nets, 4 nodes, 1000 bytes of counts of the cells, programs of up to 7 operations, 3
        // trace bits, 2 sampled bits, W = 2, 5000 bytes for the sampler's groups, 3 threads.
        let s = Sizing {
            nets: 10,
            nodes: 4,
            count_bytes: 1000,
            max_ops: 7,
            trace_bits: 3,
            sampled: 2,
            threads: 3,
        };
        assert_eq!(
            memory_bound(&s, 2, 5000),
            10 * super::NET_BYTES
                + 4 * (super::NODE_BYTES + 16)
                + 1000
                + 3 * super::BIT_BYTES
                + 2 * (21 + 64)
                + 5000
                + 3 * (8 * 2 * (7 + 1))
        );
    }

    #[test]
    fn the_budget_of_the_sampler_is_lowered_before_the_words_and_does_not_grow_with_the_pool() {
        // A replay of a few nets on a pool of 64 or more threads fits the default memory with the
        // default words: the budget of the groups is lowered, never charged per thread above the
        // limit.
        let small = |threads: u64| Sizing {
            nets: 13,
            nodes: 13,
            count_bytes: 400,
            max_ops: 20,
            trace_bits: 10,
            sampled: 10,
            threads,
        };
        let limit = DEFAULT_MEMORY as u64;
        for threads in [1, 8, 32, 64, 128, 1024] {
            let s = small(threads);
            let (w, g) = fit(&s, None, limit);
            assert_eq!(w, DEFAULT_WORDS, "{threads} threads");
            assert!(memory_bound(&s, w as u64, g) <= limit, "{threads} threads");
            assert!(g >= MIN_GROUP_BYTES, "{threads} threads");
            // The sampler's default when it fits.
            assert_eq!(
                g,
                (threads * MIN_GROUP_BYTES).min(limit / 2),
                "{threads} threads"
            );
        }
        // Short memory: the budget goes down to its floor first, then the words.
        let s = small(64);
        let limit = memory_bound(&s, 4, MIN_GROUP_BYTES);
        assert_eq!(fit(&s, None, limit), (4, MIN_GROUP_BYTES));
        // Words asked for are kept; the budget alone is lowered.
        assert_eq!(fit(&s, Some(2), limit), (2, MIN_GROUP_BYTES));
        assert_eq!(fit(&s, Some(16), limit).1, MIN_GROUP_BYTES);
    }

    #[test]
    fn a_share_outside_0_to_1_is_refused() {
        assert!(check_min_share(Some(0.0)).is_ok());
        assert!(check_min_share(Some(1.0)).is_ok());
        assert!(check_min_share(None).is_ok());
        let e = check_min_share(Some(1.5)).unwrap_err();
        assert_eq!(e.code().as_str(), "RPL0021");
        assert!(e.message.contains("1.5"), "{}", e.message);
        assert!(check_min_share(Some(f64::NAN)).is_err());
    }
}
