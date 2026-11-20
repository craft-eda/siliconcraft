//! The replay: the sampled values of the ports and registers in, the counts of every simulated
//! net out.
//!
//! # Evaluation
//!
//! The trace is sampled at the rising edge of the clock ([`sc_wave::Wave::sample`]): the sample of
//! a cycle holds the value each bit had just before the edge, the value a flop captures, so for
//! a port it is the value the logic settled to in that cycle and for a flop output it is the
//! state that held in that cycle. Cycles then do not depend on each other: a net holds `64 x W`
//! cycles in `W` words, the graph is evaluated once per block of cycles with zero delay, level by
//! level, in parallel by cost (`sc_sim`), and the toggles and the time at 1 of every net are
//! counted with the last cycle of the block before as the carry (`sc_sim::Counts`). A toggle is a
//! change of the value of a net from one cycle to the next; the first cycle is none. There is no
//! glitch: a net that changes twice inside a cycle (a hazard) counts none, as a net that settles
//! to the same value counts none.
//!
//! # Memory and parallelism
//!
//! One block in flight: `nets x W x 8` bytes of values and 24 bytes per node of counts, plus the
//! sampler's own bound (`sc_wave::sample`). `W` is [`DEFAULT_WORDS`] and is halved while the
//! values exceed [`Params::memory`], down to 1. The sampler delivers the bits of a block in
//! chunks, in order; the replay copies the inputs of each chunk into their rows and evaluates
//! when the next block starts. The copy of the inputs is serial (`bits x W` words per block, a
//! fraction of the evaluation, which is `nodes x W` words); the evaluation and the counting are
//! parallel and equal at any thread count and any `W`.

use sc_api::diag::Diagnostic;
use sc_db::Design;
use sc_sim::{Counts, Values};
use sc_wave::{Edge, SampleOptions, SampleReport, Wave};

use crate::codes::{RPL0006, RPL0007, RPL0008, RPL0009, RPL0010};
use crate::mapping::{Mapping, map_names};
use crate::netlist::{NONE, Netlist};
use crate::plan::{Matches, Plan};
use crate::trace::{Trace, read_trace};

/// The words per net of a block when the memory allows: the measured default of the kernel (the
/// page `design/frontend-and-synthesis/simulation-kernel`).
pub const DEFAULT_WORDS: usize = 16;

/// The memory of the values of one block, in bytes, above which `W` is lowered.
pub const DEFAULT_MEMORY: usize = 1 << 30;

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
    /// The bytes the values of one block may take.
    pub memory: usize,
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
        }
    }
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
    /// The cycles replayed.
    pub cycles: u64,
    /// The words per net of a block.
    pub words: usize,
    /// The sampling report of the trace (edges, unknown samples).
    pub report: SampleReport,
    /// The time of the first and the last edge, in ticks.
    pub first_edge: u64,
    /// The time of the last edge, in ticks.
    pub last_edge: u64,
    /// The ticks of one cycle: the time from the first to the last edge over the cycles between.
    pub period_ticks: f64,
    /// The tick of the trace in femtoseconds.
    pub tick_fs: u64,
    /// The notes of the run.
    pub notes: Vec<Diagnostic>,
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

/// The state of the evaluation of the blocks.
struct Run<'p> {
    plan: &'p Plan,
    values: Values,
    counts: Counts,
    /// The inputs as (slot, sample bit), sorted by sample bit.
    inputs: Vec<(u32, u32)>,
    words: usize,
    first_cycle: Option<u64>,
    cycles: usize,
}

impl Run<'_> {
    fn flush(&mut self) {
        if self.first_cycle.is_none() {
            return;
        }
        self.plan.graph.evaluate(&mut self.values);
        self.counts.add(&self.values, self.cycles);
        self.first_cycle = None;
    }

    fn block(&mut self, b: &sc_wave::SampleBlock) {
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
        for &(slot, s) in &self.inputs[a..z] {
            let k = (s - lo) as usize * w;
            self.values
                .row_mut(slot as usize)
                .copy_from_slice(&b.value[k..k + w]);
        }
    }
}

/// Replays `wave` on the netlist of `design`: reads the trace below the scope, pairs the ports
/// and flops, builds the graph, evaluates every block of cycles and counts.
///
/// # Errors
/// The errors of the reader (`WAV01xx`), `RPL0002` and `RPL0004` for a design the replay cannot
/// read, `RPL0006` for a clock that is not in the trace, `RPL0007` for a trace with no cycle in
/// the window, `RPL0008` for a trace without a usable time scale, `RPL0005` for a function the
/// kernel refuses, and `RPL0009` for values that do not fit the memory.
#[allow(
    clippy::too_many_lines,
    reason = "the steps of one replay in the order they happen"
)]
pub fn replay(design: &Design, wave: &Wave, p: &Params<'_>) -> Result<Replay, Diagnostic> {
    let nl = Netlist::new(design)?;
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
        format!("{}.", p.scope.replace('/', "."))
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
    let trace = read_trace(wave, p.scope, p.begin, p.end)?;
    let mapping = map_names(
        &nl.flop_names(),
        &nl.other_seq(),
        &nl.port_names(),
        &trace.bits,
    );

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
    };
    let plan = Plan::new(&nl, p.clock, &matches)?;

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
    let mut inputs: Vec<(u32, u32)> = plan
        .inputs
        .iter()
        .map(|&(slot, bit)| {
            let b = &trace.bits[bit as usize];
            let at = start_of
                .binary_search_by_key(&b.var, |x| x.0)
                .map_or(0, |i| start_of[i].1);
            (slot, at + b.position)
        })
        .collect();
    inputs.sort_by_key(|&(_, s)| s);

    // W, lowered until the values of a block fit.
    let nodes = plan.graph.len().max(1);
    let mut words = p.words.unwrap_or(DEFAULT_WORDS).max(1);
    if p.words.is_none() {
        while words > 1 && nodes.saturating_mul(words).saturating_mul(8) > p.memory {
            words /= 2;
        }
    }
    let values = Values::new(&plan.graph, words).ok_or_else(|| {
        Diagnostic::new(
            RPL0009,
            format!("the values of {nodes} nodes of {words} words do not fit in memory"),
        )
    })?;
    let mut run = Run {
        plan: &plan,
        counts: Counts::new(plan.graph.len()),
        values,
        inputs,
        words,
        first_cycle: None,
        cycles: 0,
    };
    let opts = SampleOptions {
        clock,
        edge: Edge::Rising,
        words,
        begin: p.begin,
        end: p.end,
        chunk_bits: 0,
    };
    let report = wave.sample(&vars, &opts, |b| run.block(b))?;
    run.flush();
    if report.cycles == 0 {
        return Err(Diagnostic::new(
            RPL0007,
            format!("the window has no rising edge of `{want}`, so there is no cycle to replay"),
        ));
    }
    let counts = run.counts;
    let (first_edge, last_edge) = (report.first_edge.unwrap_or(0), report.last_edge);
    #[allow(
        clippy::cast_precision_loss,
        reason = "ticks and cycles are far below 2^52"
    )]
    let period_ticks = if report.cycles > 1 {
        (last_edge - first_edge) as f64 / (report.cycles - 1) as f64
    } else {
        1.0
    };
    let mut notes = mapping.notes();
    notes.extend(report.diagnostics.iter().cloned());
    if report.unknown_samples > 0 {
        notes.push(Diagnostic::new(
            RPL0010,
            format!(
                "{} sampled bits of {} cycles were X, Z or without a value and are taken as 0",
                report.unknown_samples, report.cycles
            ),
        ));
    }
    Ok(Replay {
        mapping,
        trace,
        plan,
        counts,
        cycles: report.cycles,
        words,
        first_edge,
        last_edge,
        period_ticks,
        tick_fs: tick,
        report,
        notes,
    })
}
